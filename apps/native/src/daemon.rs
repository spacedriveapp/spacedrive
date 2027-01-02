//! The runtime the app's daemon calls run on, and the focus the explorer
//! publishes. The live client talks over tokio sockets, so its calls cannot
//! run on gpui's executor.

use std::sync::Arc;

use gpui::App;
use sd_native_model::adapters::dir::{DaemonFuture, DaemonRuntime};
use sd_native_model::session::FocusPublisher;
use sd_native_services::wire::SetNavigationFocusInput;
use sd_native_services::DaemonHandle;

/// Install the [`DaemonRuntime`] and [`FocusPublisher`] every window uses.
pub fn install(handle: &DaemonHandle, cx: &mut App) {
	let runtime = tokio::runtime::Builder::new_multi_thread()
		.worker_threads(2)
		.thread_name("sd-native-daemon")
		.enable_all()
		.build();
	let runtime = match runtime {
		Ok(runtime) => runtime,
		Err(error) => {
			// Calls then run on the model's fallback runtime.
			tracing::error!(%error, "could not start the daemon runtime");
			return;
		}
	};
	// It lives as long as the app.
	let runtime = Box::leak(Box::new(runtime)).handle().clone();
	let spawner = runtime.clone();
	cx.set_global(DaemonRuntime(Arc::new(move |call: DaemonFuture| {
		spawner.spawn(call);
	})));

	let explorer = handle.clients().explorer;
	cx.set_global(FocusPublisher(Arc::new(
		move |input: SetNavigationFocusInput| {
			let explorer = explorer.clone();
			runtime.spawn(async move {
				if let Err(error) = explorer.set_focus(input).await {
					tracing::debug!(error = %format!("{error:#}"), "could not publish focus");
				}
			});
		},
	)));
}
