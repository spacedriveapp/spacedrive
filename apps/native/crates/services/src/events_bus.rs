//! # Events bus
//!
//! One daemon subscription for the whole app, fanned out to every window.
//! The connection feeds each daemon event to [`EventsBus::publish`]; each
//! window holds a [`WindowEvents`] for the library it is bound to and reads
//! [`Signal`]s from it.
//!
//! Filtering by library: library events (`LibraryCreated`, `LibraryOpened`,
//! `LibraryClosed`, `LibraryDeleted`) name their library and reach only the
//! windows bound to it. Resource events carry no library id on the wire
//! (core's own `is_for_library` notes the missing envelope), so they reach
//! every window; they are invalidation hints, and a window refetches only
//! what it shows.
//!
//! [`Signal::Resync`] tells a window to drop what it holds and refetch: the
//! connection sends it when the daemon comes back, the daemon sends `Refresh`
//! when its own bus lags, and a window that falls more than the ring behind
//! gets one in place of the events it lost. Lag inside sd-client's broker is
//! still dropped silently there; that is out of reach of this crate.

use std::future::Future;

use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use sd_client::BrokerSubscription;

use crate::wire::Event;

/// The daemon event variants the app subscribes to.
pub const EVENT_TYPES: &[&str] = &[
	"JobCancelled",
	"JobCompleted",
	"JobFailed",
	"JobStarted",
	"LibraryClosed",
	"LibraryCreated",
	"LibraryDeleted",
	"LibraryOpened",
	"Refresh",
	"ResourceChanged",
	"ResourceChangedBatch",
	"ResourceDeleted",
];

/// How many signals a window may fall behind before it is told to resync.
const CAPACITY: usize = 256;

/// What a window hears.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
	/// A resource changed or was deleted. `event` is the daemon's event as
	/// it was sent, `{"ResourceChanged": {...}}` and its siblings.
	Resource { resource_type: String, event: Value },
	/// The window's own library was created, opened, closed or deleted;
	/// `kind` is the variant name.
	Library { kind: String },
	/// Drop what you hold and refetch everything.
	Resync,
}

#[derive(Debug, Clone)]
struct Envelope {
	/// `None` reaches every window.
	library: Option<Uuid>,
	signal: Signal,
}

/// The app's fan-out. Cloning shares it.
#[derive(Clone)]
pub struct EventsBus {
	tx: broadcast::Sender<Envelope>,
}

impl Default for EventsBus {
	fn default() -> Self {
		EventsBus {
			tx: broadcast::channel(CAPACITY).0,
		}
	}
}

impl EventsBus {
	/// The signals for a window bound to `library`.
	pub fn window(&self, library: Uuid) -> WindowEvents {
		WindowEvents {
			library,
			rx: self.tx.subscribe(),
		}
	}

	/// How many windows are listening.
	pub fn windows(&self) -> usize {
		self.tx.receiver_count()
	}

	/// Deliver one daemon event. Returns whether it was a library event, so
	/// the caller can reload the library list at once.
	pub fn publish(&self, event: &Value) -> bool {
		let Some(envelope) = classify(event) else {
			return false;
		};
		let library_event = matches!(envelope.signal, Signal::Library { .. });
		// Fails only when no window listens.
		let _ = self.tx.send(envelope);
		library_event
	}

	/// Tell every window to refetch.
	pub fn resync(&self) {
		let _ = self.tx.send(Envelope {
			library: None,
			signal: Signal::Resync,
		});
	}
}

/// One window's share of the bus. Dropping it stops delivery to the window.
pub struct WindowEvents {
	library: Uuid,
	rx: broadcast::Receiver<Envelope>,
}

impl WindowEvents {
	pub fn library(&self) -> Uuid {
		self.library
	}

	/// The next signal for this window. A window that fell behind gets
	/// [`Signal::Resync`] for what it lost. `None` once the bus is gone.
	pub async fn recv(&mut self) -> Option<Signal> {
		loop {
			match self.rx.recv().await {
				Ok(envelope) => {
					if envelope
						.library
						.is_none_or(|library| library == self.library)
					{
						return Some(envelope.signal);
					}
				}
				Err(broadcast::error::RecvError::Lagged(_)) => return Some(Signal::Resync),
				Err(broadcast::error::RecvError::Closed) => return None,
			}
		}
	}

	/// The next signal already waiting for this window, without waiting.
	pub fn recv_now(&mut self) -> Option<Signal> {
		loop {
			match self.rx.try_recv() {
				Ok(envelope) => {
					if envelope
						.library
						.is_none_or(|library| library == self.library)
					{
						return Some(envelope.signal);
					}
				}
				Err(broadcast::error::TryRecvError::Lagged(_)) => return Some(Signal::Resync),
				Err(_) => return None,
			}
		}
	}
}

/// Read a daemon event as the bus delivers it. Unit variants arrive as bare
/// strings and every other variant as `{"<Variant>": {...}}`.
fn classify(event: &Value) -> Option<Envelope> {
	if event.as_str() == Some("Refresh") {
		return Some(Envelope {
			library: None,
			signal: Signal::Resync,
		});
	}
	let (kind, body) = event.as_object()?.iter().next()?;
	match kind.as_str() {
		"ResourceChanged" | "ResourceChangedBatch" | "ResourceDeleted" => Some(Envelope {
			library: None,
			signal: Signal::Resource {
				resource_type: body.get("resource_type")?.as_str()?.to_owned(),
				event: event.clone(),
			},
		}),
		// Delivered like a change to a "job": every window hears it, and
		// nothing lists that type.
		"JobStarted" | "JobCompleted" | "JobFailed" | "JobCancelled" => Some(Envelope {
			library: None,
			signal: Signal::Resource {
				resource_type: "job".to_owned(),
				event: event.clone(),
			},
		}),
		"LibraryCreated" | "LibraryOpened" | "LibraryClosed" | "LibraryDeleted" => {
			let id = body.get("id")?.as_str()?.parse().ok()?;
			Some(Envelope {
				library: Some(id),
				signal: Signal::Library { kind: kind.clone() },
			})
		}
		_ => None,
	}
}

/// Where the connection reads daemon events from: the broker's subscription
/// live, a channel in tests.
pub trait EventSource {
	/// The next event, or `None` once the source is gone.
	fn next(&mut self) -> impl Future<Output = Option<Value>>;
}

impl EventSource for BrokerSubscription<Value> {
	fn next(&mut self) -> impl Future<Output = Option<Value>> {
		self.recv()
	}
}

impl EventSource for mpsc::UnboundedReceiver<Value> {
	fn next(&mut self) -> impl Future<Output = Option<Value>> {
		self.recv()
	}
}

impl Signal {
	/// This signal as the daemon event a window's readers hear on
	/// `WindowCx::events`. Resource signals carry the daemon's event as it was
	/// sent; a resync is [`Event::Refresh`]. A library signal is the window's
	/// own business and has no event.
	pub fn wire_event(&self) -> Option<Event> {
		match self {
			Signal::Resource { event, .. } => match serde_json::from_value(event.clone()) {
				Ok(event) => Some(event),
				Err(error) => {
					let kind = event
						.as_object()
						.and_then(|object| object.keys().next())
						.map_or("unknown", String::as_str);
					tracing::warn!(%error, kind, "a daemon event did not decode");
					None
				}
			},
			Signal::Resync => Some(Event::Refresh),
			Signal::Library { .. } => None,
		}
	}

	/// The name of the changed resource, for a single change whose resource
	/// has one; the first name and a count for a batch.
	pub fn resource_name(&self) -> Option<String> {
		let Signal::Resource { event, .. } = self else {
			return None;
		};
		let (_, body) = event.as_object()?.iter().next()?;
		if let Some(resource) = body.get("resource") {
			return resource.get("name")?.as_str().map(str::to_owned);
		}
		let resources = body.get("resources")?.as_array()?;
		let first = resources.first()?.get("name")?.as_str()?;
		Some(match resources.len() {
			1 => first.to_owned(),
			n => format!("{first} and {} more", n - 1),
		})
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn file_changed(name: &str) -> Value {
		json!({"ResourceChanged": {"resource_type": "file", "resource": {"name": name}}})
	}

	#[tokio::test]
	async fn resource_events_reach_every_window() {
		let bus = EventsBus::default();
		let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
		let mut first = bus.window(a);
		let mut second = bus.window(a);
		let mut other = bus.window(b);
		assert_eq!(bus.windows(), 3);

		assert!(!bus.publish(&file_changed("notes.txt")));
		for window in [&mut first, &mut second, &mut other] {
			assert_eq!(
				window.recv().await,
				Some(Signal::Resource {
					resource_type: "file".into(),
					event: file_changed("notes.txt"),
				})
			);
		}
	}

	#[tokio::test]
	async fn library_events_reach_only_their_library() {
		let bus = EventsBus::default();
		let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
		let mut on_a = bus.window(a);
		let mut on_b = bus.window(b);

		assert!(bus.publish(&json!({"LibraryClosed": {"id": b.to_string(), "name": "B"}})));
		bus.resync();

		assert_eq!(on_a.recv().await, Some(Signal::Resync));
		assert_eq!(
			on_b.recv().await,
			Some(Signal::Library {
				kind: "LibraryClosed".into()
			})
		);
		assert_eq!(on_b.recv().await, Some(Signal::Resync));
	}

	#[tokio::test]
	async fn refresh_and_lag_become_resync() {
		let bus = EventsBus::default();
		let mut window = bus.window(Uuid::from_u128(1));
		bus.publish(&json!("Refresh"));
		assert_eq!(window.recv().await, Some(Signal::Resync));

		for at in 0..CAPACITY + 10 {
			bus.publish(&file_changed(&format!("{at}.txt")));
		}
		assert_eq!(window.recv().await, Some(Signal::Resync));
	}

	#[test]
	fn signals_become_the_events_readers_hear() {
		let changed = Signal::Resource {
			resource_type: "tag".into(),
			event: json!({"ResourceChanged": {"resource_type": "tag", "resource": {"name": "Red"}}}),
		};
		assert!(matches!(
			changed.wire_event(),
			Some(Event::ResourceChanged { resource_type, .. }) if resource_type == "tag"
		));

		let batch = Signal::Resource {
			resource_type: "volume".into(),
			event: json!({"ResourceChangedBatch": {"resource_type": "volume", "resources": []}}),
		};
		assert!(matches!(
			batch.wire_event(),
			Some(Event::ResourceChangedBatch { resource_type, .. }) if resource_type == "volume"
		));

		let id = Uuid::from_u128(7);
		let deleted = Signal::Resource {
			resource_type: "tag".into(),
			event: json!({"ResourceDeleted": {"resource_type": "tag", "resource_id": id.to_string()}}),
		};
		assert!(matches!(
			deleted.wire_event(),
			Some(Event::ResourceDeleted { resource_type, resource_id })
				if resource_type == "tag" && resource_id == id
		));

		assert!(matches!(Signal::Resync.wire_event(), Some(Event::Refresh)));
		assert!(Signal::Library {
			kind: "LibraryClosed".into()
		}
		.wire_event()
		.is_none());
	}

	#[test]
	fn a_job_ending_reaches_the_windows_as_its_own_event() {
		let bus = EventsBus::default();
		let mut window = bus.window(Uuid::from_u128(1));
		bus.publish(&json!({"JobCompleted": {
			"job_id": "j", "job_type": "file_copy",
			"device_id": Uuid::from_u128(2), "output": {"type": "Success"},
		}}));
		let signal = window.recv_now().expect("delivered");
		assert!(matches!(
			signal.wire_event(),
			Some(Event::JobCompleted { job_type, .. }) if job_type == "file_copy"
		));
		assert!(EVENT_TYPES.contains(&"JobCompleted"));
	}

	#[test]
	fn other_events_are_skipped() {
		let bus = EventsBus::default();
		let _window = bus.window(Uuid::from_u128(1));
		assert!(classify(&json!("CoreStarted")).is_none());
		assert!(classify(&json!({"JobProgress": {"job_id": "x"}})).is_none());
		assert!(!bus.publish(&json!({"LibraryOpened": {"id": "not a uuid"}})));
	}
}
