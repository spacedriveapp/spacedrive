//! Pauses and cancels that meet a task as it starts or winds down. Each wait
//! is bounded, so a handle that never resolves fails its test.

use std::{
	future::Future,
	sync::{Arc, Mutex},
	time::Duration,
};

use async_trait::async_trait;
use sd_task_system::{
	ExecStatus, Interrupter, InterruptionKind, Task, TaskHandle, TaskId, TaskOutput, TaskStatus,
	TaskSystem,
};
use tokio::{runtime::Handle, sync::Semaphore, task::block_in_place};

#[derive(Debug, thiserror::Error)]
#[error("test error")]
struct TestError;

async fn bounded<T>(future: impl Future<Output = T>) -> T {
	tokio::time::timeout(Duration::from_secs(60), future)
		.await
		.expect("the task system did not get there")
}

async fn take(gate: &Semaphore) {
	bounded(gate.acquire()).await.expect("gate").forget();
}

struct Gate {
	reached: Semaphore,
	go: Semaphore,
}

impl Gate {
	fn new() -> Self {
		Self {
			reached: Semaphore::new(0),
			go: Semaphore::new(0),
		}
	}

	async fn pass(&self) {
		self.reached.add_permits(1);
		take(&self.go).await;
	}
}

/// Runs until it is interrupted, or finishes at once if it `finishes`.
struct GatedTask {
	id: TaskId,
	finishes: bool,
	/// Holds the task after its worker takes it on and before it starts.
	start: Option<Arc<Gate>>,
	/// A permit once the task is running.
	began: Arc<Semaphore>,
	/// Holds the task after it has seen a pause and before it returns.
	wind_down: Option<Arc<Gate>>,
	/// Who has asked for the id: the dispatcher, the worker, and then the
	/// task about to start this one, which is the one to hold.
	callers: Mutex<Vec<Option<tokio::task::Id>>>,
}

impl GatedTask {
	fn new() -> Self {
		Self {
			id: TaskId::new_v4(),
			finishes: false,
			start: None,
			began: Arc::new(Semaphore::new(0)),
			wind_down: None,
			callers: Mutex::default(),
		}
	}
}

#[async_trait]
impl Task<TestError> for GatedTask {
	fn id(&self) -> TaskId {
		if let Some(gate) = &self.start {
			let caller = tokio::task::try_id();
			let held = {
				let mut callers = self.callers.lock().unwrap();
				let new = !callers.contains(&caller);
				if new {
					callers.push(caller);
				}
				new && callers.len() == 3
			};
			if held {
				block_in_place(|| Handle::current().block_on(gate.pass()));
			}
		}
		self.id
	}

	async fn run(&mut self, interrupter: &Interrupter) -> Result<ExecStatus, TestError> {
		self.began.add_permits(1);
		if self.finishes {
			return Ok(ExecStatus::Done(TaskOutput::Empty));
		}
		match interrupter.await {
			InterruptionKind::Pause => {
				if let Some(gate) = &self.wind_down {
					gate.pass().await;
				}
				Ok(ExecStatus::Paused)
			}
			InterruptionKind::Cancel => Ok(ExecStatus::Canceled),
		}
	}
}

async fn assert_canceled(handle: TaskHandle<TestError>) {
	let ended = bounded(handle).await;
	assert!(matches!(ended, Ok(TaskStatus::Canceled)), "{ended:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_paused_and_canceled_before_it_starts_is_canceled() {
	let system = TaskSystem::new();
	let gate = Arc::new(Gate::new());
	let mut task = GatedTask::new();
	task.start = Some(gate.clone());
	let handle = system.dispatch(task).await.unwrap();
	take(&gate.reached).await;

	bounded(handle.pause()).await.unwrap();
	bounded(handle.cancel()).await.unwrap();
	gate.go.add_permits(1);

	assert_canceled(handle).await;
	bounded(system.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_canceled_while_a_pause_winds_down_is_canceled() {
	let system = TaskSystem::new();
	let gate = Arc::new(Gate::new());
	let mut task = GatedTask::new();
	task.wind_down = Some(gate.clone());
	let began = task.began.clone();
	let handle = system.dispatch(task).await.unwrap();
	take(&began).await;

	bounded(handle.pause()).await.unwrap();
	take(&gate.reached).await;
	bounded(handle.cancel()).await.unwrap();
	gate.go.add_permits(1);

	assert_canceled(handle).await;
	bounded(system.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_only_paused_before_it_starts_parks_and_resumes() {
	let system = TaskSystem::new();
	let gate = Arc::new(Gate::new());
	let mut task = GatedTask::new();
	task.start = Some(gate.clone());
	task.finishes = true;
	let mut handle = system.dispatch(task).await.unwrap();
	take(&gate.reached).await;

	bounded(handle.pause()).await.unwrap();
	gate.go.add_permits(1);
	// It can be resumed once its worker has parked it.
	bounded(async {
		while handle.resume().await.is_err() {
			assert!(futures::poll!(&mut handle).is_pending());
			tokio::task::yield_now().await;
		}
	})
	.await;

	let ended = bounded(handle).await;
	assert!(matches!(ended, Ok(TaskStatus::Done(_))), "{ended:?}");
	bounded(system.shutdown()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_task_paused_and_canceled_does_not_wait_for_a_worker() {
	let system = TaskSystem::new();
	let busy = system
		.dispatch_many((0..system.workers_count()).map(|_| GatedTask::new()))
		.await
		.unwrap();
	let handle = system.dispatch(GatedTask::new()).await.unwrap();

	bounded(handle.pause()).await.unwrap();
	bounded(handle.cancel()).await.unwrap();

	assert_canceled(handle).await;
	for handle in busy {
		bounded(handle.cancel()).await.unwrap();
		assert_canceled(handle).await;
	}
	bounded(system.shutdown()).await;
}
