#![cfg(unix)]

//! What the supervisor logs when it starts a service.
//!
//! This file holds a single test on purpose. `tracing` caches per callsite
//! whether anyone listens, so tests running in parallel without a subscriber
//! could switch the captured line off. One test per process rules that out.

use sd_supervisor::{
	ContainerRuntime, ProcessState, ServiceDefinition, ServiceKind, Supervisor, SupervisorConfig,
	Timing,
};
use std::{
	collections::BTreeMap,
	fmt::{Debug, Write},
	sync::{Arc, Mutex},
	time::Duration,
};
use tracing::{
	field::{Field, Visit},
	span, Event, Metadata, Subscriber,
};

/// Records every field of every event as one line.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
	fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
		if field.name() == "message" {
			let _ = write!(self.0, "{value:?}");
		} else {
			let _ = write!(self.0, " {}={value:?}", field.name());
		}
	}
}

impl Subscriber for Capture {
	fn enabled(&self, _: &Metadata<'_>) -> bool {
		true
	}

	fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
		span::Id::from_u64(1)
	}

	fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

	fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

	fn event(&self, event: &Event<'_>) {
		let mut line = Line(String::new());
		event.record(&mut line);
		self.0.lock().unwrap().push(line.0);
	}

	fn enter(&self, _: &span::Id) {}

	fn exit(&self, _: &span::Id) {}
}

// The runtime is single-threaded, so the thread-local subscriber also sees
// what the supervisor's background tasks log.
#[tokio::test(flavor = "current_thread")]
async fn start_line_names_the_service_program_and_pid_only() {
	const ARGUMENT: &str = "distinctive-argument-7f3a";
	const ENV_VALUE: &str = "distinctive-env-value-91c4";

	let capture = Capture::default();
	let _guard = tracing::subscriber::set_default(capture.clone());

	let dir = tempfile::tempdir().unwrap();
	let supervisor = Supervisor::new(SupervisorConfig {
		logs_dir: dir.path().join("logs"),
		ledger_path: dir.path().join("ports.json"),
		timing: Timing::default(),
		containers: ContainerRuntime::default(),
	});
	// `echo` exits by itself and a dev service is not respawned, so nothing
	// is left running whether or not the assertions hold.
	supervisor
		.register(ServiceDefinition {
			name: "greeter".to_string(),
			kind: ServiceKind::Daemon {
				command: vec!["/bin/echo".into(), ARGUMENT.into()],
				cwd: dir.path().to_path_buf(),
				env: BTreeMap::from([("GREETER_VALUE".to_string(), ENV_VALUE.to_string())]),
				health: "http://127.0.0.1:1/health".to_string(),
				dev: true,
			},
		})
		.await
		.unwrap();

	let mut changes = supervisor.subscribe();
	supervisor.start("greeter").await.unwrap();

	// Wait on the exit itself. The timeout only bounds a hang.
	let pid = tokio::time::timeout(Duration::from_secs(60), async {
		let mut pid = None;
		loop {
			let status = changes.recv().await.unwrap();
			pid = pid.or(status.pid);
			match status.state {
				ProcessState::Stopped => break pid,
				ProcessState::Failed => panic!("the service did not start: {status:?}"),
				_ => {}
			}
		}
	})
	.await
	.expect("the service exits by itself")
	.expect("a started service reports its pid");

	assert_eq!(
		supervisor.logs("greeter", 10).await.unwrap(),
		vec![ARGUMENT],
		"the program still receives its argument"
	);

	let lines = capture.0.lock().unwrap().clone();
	let expected = format!("[greeter] spawned /bin/echo (pid {pid})");
	assert!(lines.contains(&expected), "no start line in {lines:#?}");
	for value in [ARGUMENT, ENV_VALUE] {
		assert!(
			!lines.iter().any(|line| line.contains(value)),
			"{value} is in {lines:#?}"
		);
	}
}
