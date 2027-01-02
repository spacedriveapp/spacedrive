//! All tests run on tokio's paused clock, which moves only when advanced.

use super::*;
use crate::infra::sync::{ChangeType, SharedChangeEntry, HLC};
use crate::service::network::protocol::sync::messages::StateRecord;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::Notify;

/// What the next send of a message does. Sends succeed unless told otherwise.
#[derive(Default)]
struct Network {
	/// Every send attempted, by label
	sent: Mutex<Vec<String>>,
	failing: Mutex<HashSet<String>>,
	hanging: Mutex<HashSet<String>>,
	panicking: Mutex<HashSet<String>>,
	unpaired: Mutex<HashSet<Uuid>>,
	hung: Notify,
}

impl Network {
	fn fail(&self, label: &str) {
		self.failing.lock().unwrap().insert(label.to_string());
	}

	fn recover(&self, label: &str) {
		self.failing.lock().unwrap().remove(label);
		self.hanging.lock().unwrap().remove(label);
		self.panicking.lock().unwrap().remove(label);
	}

	fn sent(&self) -> Vec<String> {
		std::mem::take(&mut *self.sent.lock().unwrap())
	}
}

fn label(message: &SyncMessage) -> String {
	match message {
		SyncMessage::Error { message, .. } => message.clone(),
		SyncMessage::SharedChange { entry, .. } => entry.data.as_str().unwrap().to_string(),
		SyncMessage::StateChange { data, .. } => data.as_str().unwrap().to_string(),
		SyncMessage::StateBatch { records, .. } => records
			.iter()
			.map(|r| r.data.as_str().unwrap())
			.collect::<Vec<_>>()
			.join("+"),
		_ => unreachable!(),
	}
}

#[async_trait::async_trait]
impl NetworkTransport for Network {
	async fn send_sync_message(&self, _: Uuid, message: SyncMessage) -> anyhow::Result<()> {
		let label = label(&message);
		self.sent.lock().unwrap().push(label.clone());
		if self.panicking.lock().unwrap().contains(&label) {
			panic!("send panicked");
		}
		if self.hanging.lock().unwrap().contains(&label) {
			self.hung.notify_one();
			std::future::pending::<()>().await;
		}
		anyhow::ensure!(!self.failing.lock().unwrap().contains(&label), "offline");
		Ok(())
	}

	async fn send_sync_request(&self, _: Uuid, _: SyncMessage) -> anyhow::Result<SyncMessage> {
		unreachable!()
	}

	async fn get_connected_sync_partners(
		&self,
		_: Uuid,
		_: &sea_orm::DatabaseConnection,
	) -> anyhow::Result<Vec<Uuid>> {
		unreachable!()
	}

	async fn is_device_paired(&self, device_uuid: Uuid) -> bool {
		!self.unpaired.lock().unwrap().contains(&device_uuid)
	}
}

fn text(label: &str) -> SyncMessage {
	SyncMessage::Error {
		library_id: Uuid::nil(),
		message: label.to_string(),
	}
}

async fn pass(queue: &RetryQueue, network: &Network, seconds: u64) {
	tokio::time::advance(Duration::from_secs(seconds)).await;
	queue.send_ready(network).await;
}

/// Warnings logged on this thread while the guard lives.
fn capture_warnings() -> (Arc<Mutex<Vec<u8>>>, tracing::subscriber::DefaultGuard) {
	#[derive(Clone)]
	struct Sink(Arc<Mutex<Vec<u8>>>);
	impl std::io::Write for Sink {
		fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
			self.0.lock().unwrap().extend_from_slice(bytes);
			Ok(bytes.len())
		}
		fn flush(&mut self) -> std::io::Result<()> {
			Ok(())
		}
	}

	let log = Arc::new(Mutex::new(Vec::new()));
	let sink = Sink(log.clone());
	let subscriber = tracing_subscriber::fmt()
		.with_max_level(tracing::Level::WARN)
		.with_ansi(false)
		.with_writer(move || sink.clone())
		.finish();
	(log, tracing::subscriber::set_default(subscriber))
}

fn drop_warnings(log: &Mutex<Vec<u8>>) -> usize {
	String::from_utf8_lossy(&log.lock().unwrap())
		.matches("dropping message")
		.count()
}

#[tokio::test(start_paused = true)]
async fn a_successful_retry_removes_the_message() {
	let (log, _guard) = capture_warnings();
	let (queue, network) = (RetryQueue::new(), Network::default());
	queue.enqueue(Uuid::new_v4(), text("a")).await;

	pass(&queue, &network, 4).await;
	assert!(network.sent().is_empty());
	pass(&queue, &network, 1).await;
	assert_eq!(network.sent(), ["a"]);
	assert!(queue.is_empty().await);

	for _ in 0..6 {
		pass(&queue, &network, 100).await;
	}
	assert!(network.sent().is_empty());
	assert_eq!(drop_warnings(&log), 0);
}

#[tokio::test(start_paused = true)]
async fn repeated_failure_backs_off_and_drops_at_the_limit() {
	let (log, _guard) = capture_warnings();
	let (queue, network) = (RetryQueue::new(), Network::default());
	network.fail("a");
	queue.enqueue(Uuid::new_v4(), text("a")).await;

	for delay in [5, 10, 20, 40, 80] {
		pass(&queue, &network, delay - 1).await;
		assert!(network.sent().is_empty(), "sent before {delay}s");
		assert_eq!(queue.len().await, 1);
		assert_eq!(drop_warnings(&log), 0);
		pass(&queue, &network, 1).await;
		assert_eq!(network.sent(), ["a"], "not sent once at {delay}s");
	}

	assert!(queue.is_empty().await);
	assert_eq!(drop_warnings(&log), 1);
}

#[tokio::test(start_paused = true)]
async fn mixed_results_in_one_batch() {
	let (queue, network) = (RetryQueue::new(), Network::default());
	let device = Uuid::new_v4();
	network.fail("b");
	for name in ["a", "b", "c"] {
		queue.enqueue(device, text(name)).await;
	}

	pass(&queue, &network, 5).await;
	assert_eq!(network.sent(), ["a", "b", "c"]);
	assert_eq!(queue.len().await, 1);

	network.recover("b");
	pass(&queue, &network, 10).await;
	assert_eq!(network.sent(), ["b"]);
	assert!(queue.is_empty().await);
}

#[tokio::test(start_paused = true)]
async fn a_canceled_send_keeps_the_batch() {
	let queue = Arc::new(RetryQueue::new());
	let network = Arc::new(Network::default());
	network.hanging.lock().unwrap().insert("b".to_string());
	let device = Uuid::new_v4();
	for name in ["a", "b", "c"] {
		queue.enqueue(device, text(name)).await;
	}
	tokio::time::advance(Duration::from_secs(5)).await;

	let sender = tokio::spawn({
		let (queue, network) = (queue.clone(), network.clone());
		async move { queue.send_ready(network.as_ref()).await }
	});
	network.hung.notified().await;
	assert_eq!(network.sent(), ["a", "b"]);

	// Nothing leased is handed out twice.
	queue.send_ready(network.as_ref()).await;
	assert!(network.sent().is_empty());

	sender.abort();
	assert!(sender.await.unwrap_err().is_cancelled());
	assert_eq!(queue.len().await, 2);

	network.recover("b");
	queue.send_ready(network.as_ref()).await;
	assert_eq!(network.sent(), ["b", "c"]);
	assert!(queue.is_empty().await);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_send_keeps_the_message() {
	let queue = Arc::new(RetryQueue::new());
	let network = Arc::new(Network::default());
	network.panicking.lock().unwrap().insert("a".to_string());
	queue.enqueue(Uuid::new_v4(), text("a")).await;
	tokio::time::advance(Duration::from_secs(5)).await;

	let sender = tokio::spawn({
		let (queue, network) = (queue.clone(), network.clone());
		async move { queue.send_ready(network.as_ref()).await }
	});
	assert!(sender.await.unwrap_err().is_panic());
	assert_eq!(network.sent(), ["a"]);

	network.recover("a");
	queue.send_ready(network.as_ref()).await;
	assert_eq!(network.sent(), ["a"]);
	assert!(queue.is_empty().await);
}

#[tokio::test(start_paused = true)]
async fn messages_for_an_unpaired_device_are_discarded() {
	let (log, _guard) = capture_warnings();
	let (queue, network) = (RetryQueue::new(), Network::default());
	let (gone, kept) = (Uuid::new_v4(), Uuid::new_v4());
	network.fail("gone");
	network.fail("kept");
	queue.enqueue(gone, text("gone")).await;
	queue.enqueue(kept, text("kept")).await;
	pass(&queue, &network, 5).await;
	assert_eq!(network.sent(), ["gone", "kept"]);

	// Dropped before its next retry is due, without being sent.
	network.unpaired.lock().unwrap().insert(gone);
	pass(&queue, &network, 0).await;
	assert_eq!(queue.len().await, 1);
	pass(&queue, &network, 10).await;
	assert_eq!(network.sent(), ["kept"]);
	assert_eq!(drop_warnings(&log), 0);
}

fn shared(label: &str, record: Uuid, time: u64) -> SyncMessage {
	SyncMessage::SharedChange {
		library_id: Uuid::nil(),
		entry: SharedChangeEntry {
			hlc: HLC {
				timestamp: time,
				counter: 0,
				device_id: Uuid::nil(),
			},
			model_type: "layout".to_string(),
			record_uuid: record,
			change_type: ChangeType::Update,
			data: label.into(),
		},
	}
}

fn at(seconds: i64) -> chrono::DateTime<chrono::Utc> {
	chrono::DateTime::from_timestamp(seconds, 0).unwrap()
}

fn batch(records: &[(Uuid, &str, i64)]) -> SyncMessage {
	SyncMessage::StateBatch {
		library_id: Uuid::nil(),
		model_type: "volume".to_string(),
		device_id: Uuid::nil(),
		records: records
			.iter()
			.map(|&(uuid, data, time)| StateRecord {
				uuid,
				data: data.into(),
				timestamp: at(time),
			})
			.collect(),
	}
}

fn state(record: Uuid, data: &str, time: i64) -> SyncMessage {
	SyncMessage::StateChange {
		library_id: Uuid::nil(),
		model_type: "volume".to_string(),
		record_uuid: record,
		device_id: Uuid::nil(),
		data: data.into(),
		timestamp: at(time),
	}
}

#[tokio::test(start_paused = true)]
async fn an_older_change_is_not_retried_after_a_newer_one_succeeds() {
	let (queue, network) = (RetryQueue::new(), Network::default());
	let (device, record, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
	network.fail("old");
	queue.enqueue(device, shared("old", record, 1)).await;
	queue.enqueue(device, shared("other", other, 1)).await;
	queue.enqueue(device, shared("new", record, 2)).await;
	network.fail("other");

	pass(&queue, &network, 5).await;
	assert_eq!(network.sent(), ["old", "other", "new"]);
	network.recover("old");
	network.recover("other");
	pass(&queue, &network, 10).await;
	assert_eq!(network.sent(), ["other"]);
}

#[tokio::test(start_paused = true)]
async fn a_direct_send_replaces_older_queued_data_for_that_device() {
	let (queue, network) = (RetryQueue::new(), Network::default());
	let (device, second) = (Uuid::new_v4(), Uuid::new_v4());
	let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
	queue
		.enqueue(device, batch(&[(a, "a1", 1), (b, "b1", 1)]))
		.await;
	queue.enqueue(device, state(a, "a0", 0)).await;
	queue.enqueue(device, state(a, "a3", 3)).await;
	queue.enqueue(second, state(a, "second", 1)).await;

	queue.delivered(device, &batch(&[(a, "a2", 2)]));

	pass(&queue, &network, 5).await;
	assert_eq!(network.sent(), ["b1", "a3", "second"]);
}

#[tokio::test(start_paused = true)]
async fn an_older_shared_change_does_not_replace_a_newer_one() {
	let (queue, network) = (RetryQueue::new(), Network::default());
	let (device, record) = (Uuid::new_v4(), Uuid::new_v4());
	queue.enqueue(device, shared("new", record, 2)).await;
	queue.delivered(device, &shared("old", record, 1));

	pass(&queue, &network, 5).await;
	assert_eq!(network.sent(), ["new"]);
}
