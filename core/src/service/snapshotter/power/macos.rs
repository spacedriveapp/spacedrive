//! Sleep notices from IOKit.
//!
//! `IORegisterForSystemPower` delivers power messages on a run loop, so a
//! dedicated thread runs one. On will-sleep the thread holds the
//! acknowledgment until the flush finishes or the budget runs out. macOS
//! waits about 30 seconds for an answer before sleeping anyway.

use std::{
	ffi::c_void,
	sync::atomic::{AtomicU32, Ordering},
	time::Duration,
};

use tokio::{runtime::Handle, sync::mpsc};
use tracing::warn;

use super::{PowerEvent, SleepNotice};

type IoObject = u32;
type IoConnect = u32;
type NotificationPort = *mut c_void;
type RunLoopSource = *mut c_void;
type RunLoop = *mut c_void;
type CfString = *const c_void;
type Callback =
	extern "C" fn(refcon: *mut c_void, service: IoObject, message: u32, argument: *mut c_void);

const CAN_SYSTEM_SLEEP: u32 = 0xE000_0270;
const SYSTEM_WILL_SLEEP: u32 = 0xE000_0280;
const SYSTEM_HAS_POWERED_ON: u32 = 0xE000_0300;

/// Kept below the system's wait so the answer is ours, not a timeout.
const BUDGET: Duration = Duration::from_secs(20);

#[link(name = "IOKit", kind = "framework")]
extern "C" {
	fn IORegisterForSystemPower(
		refcon: *mut c_void,
		port: *mut NotificationPort,
		callback: Callback,
		notifier: *mut IoObject,
	) -> IoConnect;
	fn IOAllowPowerChange(kernel_port: IoConnect, notification_id: std::os::raw::c_long) -> i32;
	fn IONotificationPortGetRunLoopSource(port: NotificationPort) -> RunLoopSource;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
	fn CFRunLoopGetCurrent() -> RunLoop;
	fn CFRunLoopAddSource(run_loop: RunLoop, source: RunLoopSource, mode: CfString);
	fn CFRunLoopRun();
	static kCFRunLoopDefaultMode: CfString;
}

struct Listener {
	tx: mpsc::Sender<PowerEvent>,
	runtime: Handle,
	root_port: AtomicU32,
}

extern "C" fn on_power(
	refcon: *mut c_void,
	_service: IoObject,
	message: u32,
	argument: *mut c_void,
) {
	// The listener is leaked at registration and lives as long as the thread.
	let listener = unsafe { &*(refcon as *const Listener) };
	let port = listener.root_port.load(Ordering::Acquire);
	let id = argument as std::os::raw::c_long;
	match message {
		CAN_SYSTEM_SLEEP => unsafe {
			IOAllowPowerChange(port, id);
		},
		SYSTEM_WILL_SLEEP => {
			let (notice, done) = SleepNotice::new(BUDGET);
			if listener
				.tx
				.blocking_send(PowerEvent::WillSleep(notice))
				.is_ok()
			{
				listener.runtime.block_on(async {
					let _ = tokio::time::timeout(BUDGET, done).await;
				});
			}
			unsafe {
				IOAllowPowerChange(port, id);
			}
		}
		SYSTEM_HAS_POWERED_ON => {
			let _ = listener.tx.try_send(PowerEvent::DidWake);
		}
		_ => {}
	}
}

pub(super) fn spawn(tx: mpsc::Sender<PowerEvent>) {
	let runtime = Handle::current();
	let spawned = std::thread::Builder::new()
		.name("sd-power-events".into())
		.spawn(move || {
			let listener = Box::into_raw(Box::new(Listener {
				tx,
				runtime,
				root_port: AtomicU32::new(0),
			}));
			let mut port: NotificationPort = std::ptr::null_mut();
			let mut notifier: IoObject = 0;
			let root = unsafe {
				IORegisterForSystemPower(
					listener as *mut c_void,
					&mut port,
					on_power,
					&mut notifier,
				)
			};
			if root == 0 || port.is_null() {
				warn!("could not register for system power notices");
				return;
			}
			unsafe {
				(*listener).root_port.store(root, Ordering::Release);
				CFRunLoopAddSource(
					CFRunLoopGetCurrent(),
					IONotificationPortGetRunLoopSource(port),
					kCFRunLoopDefaultMode,
				);
				CFRunLoopRun();
			}
		});
	if let Err(e) = spawned {
		warn!(error = %e, "could not start the power notice thread");
	}
}
