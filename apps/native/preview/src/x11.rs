//! Rendering on Linux: the app's real X11 platform in a window on an X
//! server, read back from the server once the scene settles. Under Xvfb with
//! Mesa's lavapipe as the Vulkan driver this needs no GPU, which is what
//! `scripts/preview-linux.sh` sets up.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{bail, Context as _};
use gpui::{point, px, size, Bounds, WindowBounds, WindowOptions};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, ImageFormat, ImageOrder, PropMode};
use x11rb::wrapper::ConnectionExt as _;

use super::{build_view, install_theme, progress, save, Run, Settle, FRAME};

/// gpui's X11 client reads its scale from here before anything else.
const SCALE_ENV: &str = "GPUI_X11_SCALE_FACTOR";

/// Set the scale gpui's X11 client starts with. Call before any thread
/// starts, since it writes the environment.
pub fn configure(scale: f32) {
	// SAFETY: called from main before the preview starts its own threads.
	unsafe { std::env::set_var(SCALE_ENV, scale.to_string()) };
}

pub fn render(run: Run) -> anyhow::Result<()> {
	let result: Rc<RefCell<Option<anyhow::Result<()>>>> = Rc::new(RefCell::new(None));
	let outcome = result.clone();
	gpui_platform::application().run(move |cx| {
		gpui_component::init(cx);
		cx.spawn(async move |cx| {
			let rendered = render_shots(&run, cx).await;
			*outcome.borrow_mut() = Some(rendered);
			cx.update(|cx| cx.quit());
		})
		.detach();
	});
	let result = result.borrow_mut().take();
	result.unwrap_or_else(|| bail!("the app quit before rendering"))
}

/// Fail before any daemon starts when a viewport at `scale` is larger than
/// the X screen, since a window is read back only where it is on screen.
pub fn check_fits(viewports: &[(u32, u32)], scale: f32) -> anyhow::Result<()> {
	let (conn, screen) = x11rb::connect(None).context("connect to the X server")?;
	let root = &conn.setup().roots[screen];
	let (screen_w, screen_h) = (
		u32::from(root.width_in_pixels),
		u32::from(root.height_in_pixels),
	);
	for &(width, height) in viewports {
		let (w, h) = (
			(width as f32 * scale).round() as u32,
			(height as f32 * scale).round() as u32,
		);
		if w > screen_w || h > screen_h {
			bail!(
				"viewport {width}x{height} at {scale}x needs {w}x{h} pixels, larger than the {screen_w}x{screen_h} X screen"
			);
		}
	}
	Ok(())
}

async fn render_shots(run: &Run, cx: &mut gpui::AsyncApp) -> anyhow::Result<()> {
	let server = Server::connect()?;
	// gpui's Linux platform quits when its last window closes, so each
	// window stays open until the next one is up.
	let mut previous: Option<gpui::AnyWindowHandle> = None;
	for shot in &run.shots {
		let (width, height) = shot.viewport.size;
		cx.update(|cx| install_theme(shot.theme, cx));
		let expected = run.target.path(shot.scene);
		let options = WindowOptions {
			window_bounds: Some(WindowBounds::Windowed(Bounds {
				origin: point(px(0.0), px(0.0)),
				size: size(px(width as f32), px(height as f32)),
			})),
			titlebar: None,
			is_resizable: false,
			..Default::default()
		};
		let photos = Rc::new(RefCell::new(None));
		let built = photos.clone();
		let window = cx.open_window(options, |window, cx| {
			let (root, view) = build_view(shot, &run.target, window, cx);
			*built.borrow_mut() = Some(view);
			root
		})?;
		let photos = photos
			.borrow_mut()
			.take()
			.context("the window built no view")?;
		if let Some(previous) = previous.replace(window.into()) {
			previous.update(cx, |_, window, _| window.remove_window())?;
		}

		let id = window.update(cx, |_, window, _| x11_window(window))??;
		let mut settle = Settle::new(run.timeout);
		loop {
			cx.background_executor().timer(FRAME).await;
			server.poke(id)?;
			window.update(cx, |_, window, _| window.refresh())?;
			let progress = cx.update(|cx| progress(&photos, &expected, cx));
			if settle.observe(progress, shot.scene)? {
				break;
			}
		}
		// Let the settled frame reach the server before reading it back.
		for _ in 0..6 {
			server.poke(id)?;
			window.update(cx, |_, window, _| window.refresh())?;
			cx.background_executor().timer(FRAME).await;
		}

		let image = server.capture(id)?;
		save(&image, shot, run.scale)?;
	}
	Ok(())
}

fn x11_window(window: &gpui::Window) -> anyhow::Result<u32> {
	// gpui's own `window_handle` shadows the trait's.
	let handle = HasWindowHandle::window_handle(window)
		.map_err(|error| anyhow::anyhow!("no native window: {error}"))?;
	match handle.as_raw() {
		RawWindowHandle::Xlib(handle) => Ok(handle.window as u32),
		RawWindowHandle::Xcb(handle) => Ok(handle.window.get()),
		other => bail!("not an X11 window: {other:?}"),
	}
}

/// A second connection to the X server, beside gpui's own.
struct Server {
	conn: x11rb::rust_connection::RustConnection,
	tick: u32,
}

impl Server {
	fn connect() -> anyhow::Result<Self> {
		let (conn, _) = x11rb::connect(None).context("connect to the X server")?;
		let tick = conn
			.intern_atom(false, b"_SD_PREVIEW_TICK")?
			.reply()
			.context("intern an atom")?
			.atom;
		Ok(Server { conn, tick })
	}

	/// Send the window an event. gpui reads X events only when its socket
	/// turns readable, so events it pulled in while creating the window (the
	/// map among them) wait for the next one. A desktop always sends more;
	/// a bare Xvfb sends nothing, and the window never starts drawing.
	fn poke(&self, window: u32) -> anyhow::Result<()> {
		self.conn
			.change_property8(PropMode::REPLACE, window, self.tick, AtomEnum::STRING, b"1")?;
		self.conn.flush()?;
		Ok(())
	}

	/// Read a window's pixels back as RGBA.
	fn capture(&self, window: u32) -> anyhow::Result<image::RgbaImage> {
		let conn = &self.conn;
		let geometry = conn.get_geometry(window)?.reply()?;
		let (width, height) = (geometry.width, geometry.height);
		let reply = conn
			.get_image(ImageFormat::Z_PIXMAP, window, 0, 0, width, height, !0)?
			.reply()
			.context("read the window back")?;
		let setup = conn.setup();
		let bits = setup
			.pixmap_formats
			.iter()
			.find(|format| format.depth == reply.depth)
			.map(|format| format.bits_per_pixel);
		if bits != Some(32) || setup.image_byte_order != ImageOrder::LSB_FIRST {
			bail!(
				"unsupported X image format: depth {} at {bits:?} bits per pixel; run Xvfb with -screen 0 WxHx24",
				reply.depth
			);
		}
		let mut rgba = Vec::with_capacity(reply.data.len());
		for pixel in reply.data.chunks_exact(4) {
			rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
		}
		image::RgbaImage::from_raw(u32::from(width), u32::from(height), rgba)
			.context("the X server returned a short image")
	}
}
