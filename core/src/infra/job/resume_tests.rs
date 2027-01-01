//! Pausing and resuming jobs through the job manager: a resume continues the
//! work once, and a pause never rewrites how a job ended.

use std::{
	collections::HashMap,
	future::Future,
	sync::{
		atomic::{AtomicBool, AtomicU32, Ordering},
		Arc, LazyLock, Mutex,
	},
	time::Duration,
};

use sea_orm::{ActiveModelTrait, ActiveValue::Set};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use super::{database, manager::JobManager, prelude::*};
use crate::{
	infra::event::{Event, EventSubscriber},
	library::Library,
};

/// What a test and its job use to take turns.
struct Gates {
	/// A permit each time a run arrives at a step.
	arrived: Semaphore,
	/// A permit lets the step go on.
	go: Semaphore,
	/// Set to have the step end at the interrupt that is on its way.
	interrupt_next: AtomicBool,
	/// A permit when a run has seen an interrupt.
	stopping: Semaphore,
	/// A permit lets an interrupted run return, if `holds_on_interrupt`.
	wind_down: Semaphore,
	runs: AtomicU32,
	running: AtomicU32,
	most_running: AtomicU32,
	steps_done: AtomicU32,
}

impl Gates {
	fn get(key: &str) -> Arc<Self> {
		static GATES: LazyLock<Mutex<HashMap<String, Arc<Gates>>>> = LazyLock::new(Mutex::default);
		GATES
			.lock()
			.unwrap()
			.entry(key.to_string())
			.or_insert_with(|| {
				Arc::new(Gates {
					arrived: Semaphore::new(0),
					go: Semaphore::new(0),
					interrupt_next: AtomicBool::new(false),
					stopping: Semaphore::new(0),
					wind_down: Semaphore::new(0),
					runs: AtomicU32::new(0),
					running: AtomicU32::new(0),
					most_running: AtomicU32::new(0),
					steps_done: AtomicU32::new(0),
				})
			})
			.clone()
	}

	/// Let the step go on to meet a pause or cancel that has been asked
	/// for. A job is marked paused before the request reaches it, so it
	/// waits for the request instead of looking for it once.
	fn go_into_interrupt(&self) {
		self.interrupt_next.store(true, Ordering::SeqCst);
		self.go.add_permits(1);
	}

	/// A step, up to the interrupt it was told to meet, if any.
	async fn step(&self, ctx: &JobContext<'_>) -> JobResult<()> {
		self.arrived.add_permits(1);
		take(&self.go).await;
		if self.interrupt_next.swap(false, Ordering::SeqCst) {
			bounded(async {
				loop {
					ctx.check_interrupt().await?;
					tokio::task::yield_now().await;
				}
			})
			.await
		} else {
			Ok(())
		}
	}

	fn runs(&self) -> u32 {
		self.runs.load(Ordering::SeqCst)
	}
}

static EXPECTED_INTERRUPTS: Mutex<Vec<JobId>> = Mutex::new(Vec::new());

/// Have the job's next interrupt check wait for the pause or cancel that is
/// on its way, so where it lands does not depend on how fast it travels.
pub(crate) fn expect_interrupt(job: JobId) {
	EXPECTED_INTERRUPTS.lock().unwrap().push(job);
}

pub(super) async fn meet_expected_interrupt(ctx: &JobContext<'_>) -> JobResult<()> {
	let expected = {
		let mut jobs = EXPECTED_INTERRUPTS.lock().unwrap();
		let at = jobs.iter().position(|job| *job == ctx.id);
		at.map(|at| jobs.swap_remove(at)).is_some()
	};
	if expected {
		bounded(std::future::IntoFuture::into_future(ctx.interrupter)).await;
		return Err(JobError::Interrupted);
	}
	Ok(())
}

/// Holds a dispatched run between its worker taking it on and its start.
struct StartGate {
	job: JobId,
	/// The tasks that have asked for the run's id: whoever dispatched it,
	/// then the worker, then the task that is about to start it.
	callers: Mutex<Vec<Option<tokio::task::Id>>>,
	reached: Semaphore,
	go: Semaphore,
}

static START_GATES: Mutex<Vec<Arc<StartGate>>> = Mutex::new(Vec::new());

fn hold_start(job: JobId) -> Arc<StartGate> {
	let gate = Arc::new(StartGate {
		job,
		callers: Mutex::default(),
		reached: Semaphore::new(0),
		go: Semaphore::new(0),
	});
	START_GATES.lock().unwrap().push(gate.clone());
	gate
}

pub(super) fn before_start(job: JobId) {
	let gate = {
		let mut gates = START_GATES.lock().unwrap();
		let Some(at) = gates.iter().position(|gate| gate.job == job) else {
			return;
		};
		let mut callers = gates[at].callers.lock().unwrap();
		let caller = tokio::task::try_id();
		if !callers.contains(&caller) {
			callers.push(caller);
		}
		if callers.len() < 3 {
			return;
		}
		drop(callers);
		gates.swap_remove(at)
	};
	gate.reached.add_permits(1);
	tokio::task::block_in_place(|| {
		tokio::runtime::Handle::current().block_on(take(&gate.go));
	});
}

async fn take(gate: &Semaphore) {
	bounded(gate.acquire()).await.expect("gate").forget();
}

/// A bound on a hang, never on how fast something happens.
async fn bounded<T>(future: impl Future<Output = T>) -> T {
	tokio::time::timeout(Duration::from_secs(120), future)
		.await
		.expect("the job did not get there")
}

#[derive(Debug, Serialize, Deserialize, Job)]
struct StepsJob {
	key: String,
	steps: u32,
	done: u32,
	holds_on_interrupt: bool,
}

impl StepsJob {
	fn new(steps: u32) -> Self {
		Self {
			key: uuid::Uuid::new_v4().to_string(),
			steps,
			done: 0,
			holds_on_interrupt: false,
		}
	}
}

impl Job for StepsJob {
	const NAME: &'static str = "test_resume_steps";
	const RESUMABLE: bool = true;
}

impl crate::infra::job::traits::DynJob for StepsJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}
}

#[async_trait::async_trait]
impl JobHandler for StepsJob {
	type Output = JobOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		let gates = Gates::get(&self.key);
		gates.runs.fetch_add(1, Ordering::SeqCst);
		let running = gates.running.fetch_add(1, Ordering::SeqCst) + 1;
		gates.most_running.fetch_max(running, Ordering::SeqCst);

		while self.done < self.steps {
			if let Err(interrupt) = gates.step(&ctx).await {
				gates.stopping.add_permits(1);
				if self.holds_on_interrupt {
					take(&gates.wind_down).await;
				}
				gates.running.fetch_sub(1, Ordering::SeqCst);
				return Err(interrupt);
			}
			self.done += 1;
			gates.steps_done.fetch_add(1, Ordering::SeqCst);
			ctx.progress(Progress::count(self.done as usize, self.steps as usize));
		}

		gates.running.fetch_sub(1, Ordering::SeqCst);
		Ok(JobOutput::Success)
	}
}

/// A job that does not say it can be resumed.
#[derive(Debug, Serialize, Deserialize, Job)]
struct OneShotJob {
	key: String,
}

impl Job for OneShotJob {
	const NAME: &'static str = "test_resume_one_shot";
	const RESUMABLE: bool = false;
}

impl crate::infra::job::traits::DynJob for OneShotJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}
}

#[async_trait::async_trait]
impl JobHandler for OneShotJob {
	type Output = JobOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		Gates::get(&self.key).step(&ctx).await?;
		Ok(JobOutput::Success)
	}
}

struct Setup {
	_data: tempfile::TempDir,
	core: crate::Core,
	library: Arc<Library>,
}

impl Setup {
	async fn new() -> Self {
		let data = tempfile::tempdir().expect("data dir");
		let core = crate::Core::new(data.path().to_path_buf())
			.await
			.expect("core");
		let library = core
			.libraries
			.create_library("Resume", None, core.context.clone())
			.await
			.expect("library");
		Self {
			_data: data,
			core,
			library,
		}
	}

	fn jobs(&self) -> &JobManager {
		self.library.jobs()
	}

	/// A job manager that knows only what is on disk, as after a restart.
	async fn restarted(&self) -> JobManager {
		JobManager::new(
			self.library.path().to_path_buf(),
			self.core.context.clone(),
			self.library.id(),
		)
		.await
		.expect("job manager")
	}

	async fn row(&self, id: JobId) -> database::jobs::Model {
		self.jobs()
			.database()
			.get_job(id)
			.await
			.expect("jobs database")
			.expect("job row")
	}

	/// The row's status once the job has recorded how it ended.
	async fn settled_status(&self, id: JobId) -> String {
		bounded(async {
			loop {
				let status = self.row(id).await.status;
				if status != "running" && status != "queued" {
					break status;
				}
				tokio::task::yield_now().await;
			}
		})
		.await
	}

	/// Pause `handle`'s job, waiting for its run at a step.
	async fn pause(&self, handle: &JobHandle, gates: &Gates) {
		let pausing = tokio::spawn({
			let library = self.library.clone();
			let id = handle.id();
			async move { library.jobs().pause_job(id).await }
		});
		marked_paused(handle).await;
		gates.go_into_interrupt();
		bounded(pausing).await.expect("task").expect("paused");
		// The state is saved as the run ends, before a resume may read it.
		bounded(async {
			while rmp_serde::from_slice::<StepsJob>(&self.row(handle.id()).await.state)
				.expect("state")
				.done != gates.steps_done.load(Ordering::SeqCst)
			{
				tokio::task::yield_now().await;
			}
		})
		.await;
	}
}

async fn marked_paused(handle: &JobHandle) {
	let mut status = handle.subscribe_status();
	bounded(status.wait_for(|status| *status == JobStatus::Paused))
		.await
		.expect("status channel");
}

async fn completions(events: &mut EventSubscriber, id: JobId) -> usize {
	let id = id.to_string();
	let is_ours =
		|event: &Event| matches!(event, Event::JobCompleted { job_id, .. } if *job_id == id);
	bounded(async { while !is_ours(&events.recv().await.expect("events")) {} }).await;
	let mut count = 1;
	while let Ok(event) = events.try_recv() {
		count += usize::from(is_ours(&event));
	}
	count
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_job_continues_and_finishes() {
	let setup = Setup::new().await;
	let job = StepsJob::new(3);
	let gates = Gates::get(&job.key);
	let mut events = setup.core.context.events.subscribe();
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	gates.go.add_permits(1);
	take(&gates.arrived).await;

	setup.pause(&handle, &gates).await;
	assert_eq!(setup.row(handle.id()).await.status, "paused");
	let mut progress = handle.subscribe_progress();

	setup.jobs().resume_job(handle.id()).await.expect("resumed");
	assert_eq!(handle.status(), JobStatus::Running);
	gates.go.add_permits(2);

	bounded(handle.wait()).await.expect("completed");
	assert_eq!(gates.runs(), 2);
	assert_eq!(
		gates.steps_done.load(Ordering::SeqCst),
		3,
		"the resumed run took up where the pause left it"
	);
	bounded(async {
		loop {
			let update = progress.recv().await.expect("progress");
			if update.as_percentage() == Some(1.0) {
				break;
			}
		}
	})
	.await;
	assert_eq!(completions(&mut events, handle.id()).await, 1);
	assert_eq!(setup.settled_status(handle.id()).await, "completed");
	setup.core.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_quick_resumes_run_the_job_once() {
	let setup = Setup::new().await;
	let job = StepsJob::new(2);
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	setup.pause(&handle, &gates).await;

	let (first, second) = tokio::join!(
		setup.jobs().resume_job(handle.id()),
		setup.jobs().resume_job(handle.id())
	);
	assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
	gates.go.add_permits(2);

	bounded(handle.wait()).await.expect("completed");
	assert_eq!(gates.runs(), 2);
	assert_eq!(gates.most_running.load(Ordering::SeqCst), 1);
	assert_eq!(gates.steps_done.load(Ordering::SeqCst), 2);
	setup.core.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_waits_for_the_paused_run_to_end() {
	let setup = Setup::new().await;
	let mut job = StepsJob::new(2);
	job.holds_on_interrupt = true;
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;

	let pausing = tokio::spawn({
		let library = setup.library.clone();
		let id = handle.id();
		async move { library.jobs().pause_job(id).await }
	});
	marked_paused(&handle).await;
	gates.go_into_interrupt();
	take(&gates.stopping).await;

	let mut resuming = std::pin::pin!(setup.jobs().resume_job(handle.id()));
	assert!(futures::poll!(resuming.as_mut()).is_pending());
	assert_eq!(gates.runs(), 1);
	assert_eq!(handle.status(), JobStatus::Paused);

	gates.wind_down.add_permits(1);
	bounded(resuming).await.expect("resumed");
	bounded(pausing).await.expect("task").expect("paused");
	gates.go.add_permits(2);

	bounded(handle.wait()).await.expect("completed");
	assert_eq!(gates.runs(), 2);
	assert_eq!(gates.most_running.load(Ordering::SeqCst), 1);
	setup.core.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_that_arrives_as_the_job_finishes_keeps_the_final_status() {
	let setup = Setup::new().await;
	let job = StepsJob::new(1);
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;

	let pausing = tokio::spawn({
		let library = setup.library.clone();
		let id = handle.id();
		async move { library.jobs().pause_job(id).await }
	});
	marked_paused(&handle).await;
	gates.go.add_permits(1);
	let paused = bounded(pausing).await.expect("task");

	assert_eq!(setup.row(handle.id()).await.status, "completed");
	assert!(paused.is_err(), "{paused:?}");
	assert_eq!(handle.status(), JobStatus::Completed);
	bounded(handle.wait()).await.expect("completed");
	setup.core.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_resume_leaves_the_job_resumable() {
	let setup = Setup::new().await;
	let job = StepsJob::new(1);
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	setup.pause(&handle, &gates).await;

	let saved = setup.row(handle.id()).await.state;
	let write_state = |state: Vec<u8>| database::jobs::ActiveModel {
		id: Set(handle.id().to_string()),
		state: Set(state),
		..Default::default()
	};
	let db = setup.jobs().database().conn();
	write_state(b"not a job".to_vec())
		.update(db)
		.await
		.expect("written");

	let failed = setup.jobs().resume_job(handle.id()).await;
	assert!(failed.is_err(), "{failed:?}");
	assert_eq!(handle.status(), JobStatus::Paused);
	assert_eq!(setup.row(handle.id()).await.status, "paused");

	write_state(saved).update(db).await.expect("restored");
	setup.jobs().resume_job(handle.id()).await.expect("resumed");
	gates.go.add_permits(1);
	bounded(handle.wait()).await.expect("completed");
	setup.core.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_cannot_be_resumed_stays_paused() {
	let setup = Setup::new().await;
	let job = OneShotJob {
		key: uuid::Uuid::new_v4().to_string(),
	};
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	let pausing = tokio::spawn({
		let library = setup.library.clone();
		let id = handle.id();
		async move { library.jobs().pause_job(id).await }
	});
	marked_paused(&handle).await;
	gates.go_into_interrupt();
	bounded(pausing).await.expect("task").expect("paused");

	let resumed = setup.jobs().resume_job(handle.id()).await;
	assert!(resumed.is_err(), "{resumed:?}");
	assert_eq!(handle.status(), JobStatus::Paused);
	assert_eq!(setup.row(handle.id()).await.status, "paused");
	setup
		.jobs()
		.cancel_job(handle.id())
		.await
		.expect("cancelled");
	setup.core.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_resumes_a_job_paused_by_shutdown() {
	let setup = Setup::new().await;
	let job = StepsJob::new(2);
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	let shutting_down = tokio::spawn({
		let library = setup.library.clone();
		async move { library.jobs().shutdown().await }
	});
	marked_paused(&handle).await;
	gates.go_into_interrupt();
	bounded(shutting_down)
		.await
		.expect("task")
		.expect("shutdown");

	let restarted = setup.restarted().await;
	restarted
		.resume_interrupted_jobs_after_load()
		.await
		.expect("reconciled");
	let resumed = restarted.get_job(handle.id()).await.expect("resumed");
	gates.go.add_permits(2);
	bounded(resumed.wait()).await.expect("completed");
	assert_eq!(gates.runs(), 2);
	assert_eq!(gates.steps_done.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_does_not_wait_out_a_job_that_is_slow_to_stop() {
	let setup = Setup::new().await;
	let mut job = StepsJob::new(1);
	job.holds_on_interrupt = true;
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	let shutting_down = tokio::spawn({
		let library = setup.library.clone();
		async move { library.jobs().shutdown().await }
	});
	marked_paused(&handle).await;
	gates.go_into_interrupt();
	bounded(shutting_down)
		.await
		.expect("task")
		.expect("shutdown");

	assert_eq!(gates.running.load(Ordering::SeqCst), 1);
	let row = setup
		.restarted()
		.await
		.database()
		.get_job(handle.id())
		.await;
	assert_eq!(row.expect("jobs database").expect("row").status, "paused");
	gates.wind_down.add_permits(1);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_resumes_of_a_job_known_only_by_its_row_run_it_once() {
	let setup = Setup::new().await;
	let job = StepsJob::new(1);
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	setup.pause(&handle, &gates).await;

	let restarted = setup.restarted().await;
	let (first, second) = tokio::join!(
		restarted.resume_job(handle.id()),
		restarted.resume_job(handle.id())
	);
	assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
	let resumed = restarted.get_job(handle.id()).await.expect("in memory");
	gates.go.add_permits(1);
	bounded(resumed.wait()).await.expect("completed");
	assert_eq!(gates.runs(), 2);
	assert_eq!(gates.most_running.load(Ordering::SeqCst), 1);
}

/// A pause that lands after a resume and before its run starts ends that run,
/// and the job can still be resumed and cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_right_after_a_resume_ends_the_run_before_it_starts() {
	let setup = Setup::new().await;
	let job = StepsJob::new(2);
	let gates = Gates::get(&job.key);
	let handle = setup.jobs().dispatch(job).await.expect("dispatched");
	take(&gates.arrived).await;
	setup.pause(&handle, &gates).await;

	let start = hold_start(handle.id());
	setup.jobs().resume_job(handle.id()).await.expect("resumed");
	take(&start.reached).await;
	let controller = setup.jobs().run_controller(handle.id()).await;
	let controller = controller.expect("a run");
	let pausing = tokio::spawn({
		let library = setup.library.clone();
		let id = handle.id();
		async move { library.jobs().pause_job(id).await }
	});
	// Both of a pause's requests are in before the run is let go.
	bounded(async {
		while !controller.is_done() {
			tokio::task::yield_now().await;
		}
	})
	.await;
	start.go.add_permits(1);
	bounded(pausing).await.expect("task").expect("paused");
	assert_eq!(gates.runs(), 1, "the held run never reached the job");
	assert_eq!(handle.status(), JobStatus::Paused);
	assert_eq!(setup.row(handle.id()).await.status, "paused");

	bounded(setup.jobs().resume_job(handle.id()))
		.await
		.expect("resumed again");
	take(&gates.arrived).await;
	gates.go.add_permits(1);
	take(&gates.arrived).await;
	assert_eq!(gates.runs(), 2);
	assert_eq!(gates.steps_done.load(Ordering::SeqCst), 1);

	gates.go_into_interrupt();
	bounded(setup.jobs().cancel_job(handle.id()))
		.await
		.expect("cancelled");
	assert!(setup.jobs().resume_job(handle.id()).await.is_err());
	setup.core.shutdown().await.expect("shutdown");
}

/// A move paused partway moves the rest once resumed, and only once.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_paused_partway_finishes_after_a_resume() {
	use crate::{
		domain::{SdPath, SdPathBatch},
		ops::files::{
			copy::{input::CopyMethod, when_unlinking, FileCopyJob, MoveMode},
			fixture::Fixture,
		},
	};

	let fixture = Fixture::new().await;
	let names: Vec<String> = (0..64).map(|n| format!("{n:02}.txt")).collect();
	let here = |path| SdPath::physical("local".to_string(), path);
	for name in &names {
		std::fs::write(fixture.source.join(name), name).expect("written");
	}
	let mut job = FileCopyJob::new_move(
		SdPathBatch::new(names.iter().map(|n| here(fixture.source.join(n))).collect()),
		here(fixture.destination.clone()),
		MoveMode::Move,
	);
	job.options.copy_method = CopyMethod::Streaming;

	// The pause is asked for while the first file is being moved, and the
	// check before the second waits for it.
	let (id_tx, id_rx) = std::sync::mpsc::channel::<JobHandle>();
	let library = fixture.library.clone();
	let (pausing_tx, mut pausing_rx) = tokio::sync::mpsc::unbounded_channel();
	let runtime = tokio::runtime::Handle::current();
	when_unlinking(&fixture.source.join(&names[0]), move |_| {
		tokio::task::block_in_place(|| {
			let handle = id_rx
				.recv_timeout(Duration::from_secs(120))
				.expect("handle");
			let id = handle.id();
			expect_interrupt(id);
			let pausing = runtime.spawn(async move { library.jobs().pause_job(id).await });
			pausing_tx.send(pausing).expect("the test waits");
		});
		Ok(())
	});

	let handle = fixture
		.library
		.jobs()
		.dispatch(job)
		.await
		.expect("dispatched");
	id_tx.send(handle.clone()).expect("the hook waits");
	let pausing = bounded(pausing_rx.recv()).await.expect("asked");
	bounded(pausing).await.expect("task").expect("paused");

	let count = |folder: &std::path::Path| std::fs::read_dir(folder).expect("folder").count();
	assert_eq!(count(&fixture.destination), 1);
	assert_eq!(count(&fixture.source), names.len() - 1);

	fixture
		.library
		.jobs()
		.resume_job(handle.id())
		.await
		.expect("resumed");
	let output = bounded(handle.wait()).await.expect("completed");
	assert!(
		matches!(
			output,
			JobOutput::FileMove {
				moved_count: 64,
				failed_count: 0,
				..
			}
		),
		"{output:?}"
	);
	assert_eq!(count(&fixture.source), 0);
	for name in &names {
		let there = std::fs::read_to_string(fixture.destination.join(name)).expect("moved");
		assert_eq!(&there, name);
	}
}
