//! Rendering through gpui's headless platform: no window server, a clock
//! that only moves when told to, and a fixed 2x scale. Frames are drawn on
//! demand and read back through the platform's offscreen renderer, which
//! exists on macOS (Metal). Elsewhere this host runs everything but the read
//! back, which is how the Linux build checks it.

use std::sync::Arc;

use anyhow::{bail, Context as _};
use gpui::{px, size, AnyWindowHandle, HeadlessAppContext};

use super::{build_view, install_theme, save, Run, Settle, FRAME};

/// gpui's headless window draws at 2x, whatever the display.
const HEADLESS_SCALE: f32 = 2.0;

/// Refuse a scale this platform's renderer cannot honor.
pub fn check_scale(scale: f32) -> anyhow::Result<()> {
	if cfg!(target_os = "linux") || scale == HEADLESS_SCALE {
		return Ok(());
	}
	bail!("--scale {scale}: this platform renders previews at {HEADLESS_SCALE} only")
}

pub fn render(run: Run) -> anyhow::Result<()> {
	let text_system = gpui_platform::current_platform(true).text_system();
	let mut cx = HeadlessAppContext::with_platform(
		text_system,
		Arc::new(sd_native_theme::Assets),
		gpui_platform::current_headless_renderer,
	);
	cx.update(gpui_component::init);
	let rendered = render_shots(&run, &mut cx);
	// Dropping the context shuts the app down through the test scheduler,
	// which deadlocks against the services' foreign wakers. The process
	// is about to exit, so let it go without the shutdown.
	std::mem::forget(cx);
	rendered
}

fn render_shots(run: &Run, cx: &mut HeadlessAppContext) -> anyhow::Result<()> {
	for shot in &run.shots {
		let (width, height) = shot.viewport.size;
		cx.update(|cx| install_theme(shot.theme, cx));
		let mut built = None;
		let window = cx.open_window(size(px(width as f32), px(height as f32)), |window, cx| {
			let (root, scene) = build_view(shot, &run.env, window, cx);
			built = Some(scene);
			root
		})?;
		let window: AnyWindowHandle = window.into();
		let built = built.context("the window built no view")?;

		let mut settle = Settle::new(run.timeout);
		loop {
			cx.run_until_parked();
			cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))?;
			let progress = cx.update(|cx| (built.progress)(cx));
			if settle.observe(progress, shot.scene)? {
				break;
			}
			std::thread::sleep(FRAME);
		}

		let image = cx
			.capture_screenshot(window)
			.context("read the frame back")?;
		save(&image, shot, run.scale)?;
		cx.update_window(window, |_, window, _| window.remove_window())?;
		cx.run_until_parked();
	}
	Ok(())
}
