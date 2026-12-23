//! The Quick Preview layer, drawn over the workspace. Closed, it renders nothing and so catches
//! no input. Open, it covers the workspace (`QuickPreviewFullscreen.tsx`): a header with
//! previous, next, the name and close, the viewer for the file's kind between the side panels,
//! and the key hint at the bottom.

use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
	div, img, px, relative, svg, uniform_list, AnyElement, App, Context, Empty, Entity,
	EventEmitter, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
	MouseUpEvent, ObjectFit, Pixels, ScrollWheelEvent, SharedString, Task, UniformListScrollHandle,
	Window,
};

use sd_native_model::{Row, RowId, RowSource, Selection, ThemeMode, Thumbs, WindowCx};
use sd_native_services::wire::SdPath;
use sd_native_services::ExplorerClient;
use sd_native_theme::{ActiveTheme as _, Assets};

use crate::actions::{
	ClosePreview, NextFile, PreviousFile, ZoomIn, ZoomOut, ZoomReset, KEY_CONTEXT,
};
use crate::content::{
	fallback_icon_name, read_text_prefix, split_lines, viewer_for, Viewer, TEXT_LIMIT,
};
use crate::navigation::Navigation;
use crate::zoom::ZoomPan;

/// `top-14`: the content sits 56 px under the layer's top, below the 48 px header.
const CONTENT_TOP: Pixels = px(56.0);
/// `pb-10`.
const CONTENT_BOTTOM: Pixels = px(40.0);
const HEADER_HEIGHT: Pixels = px(48.0);
const TEXT_LINE_HEIGHT: Pixels = px(24.0);
/// A monospace digit at `text-sm`, for sizing the line-number gutter.
const DIGIT_WIDTH: f32 = 8.5;

#[cfg(target_os = "macos")]
const MONO: &str = "Menlo";
#[cfg(target_os = "windows")]
const MONO: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const MONO: &str = "monospace";

/// Where the layer sits in the window. The defaults are the shell's workspace: right of the
/// 220 px sidebar and 10 px in from the other edges (`SHELL_SIDEBAR_WIDTH`,
/// `ShellLayout.tsx:143-146`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Insets {
	pub left: Pixels,
	pub top: Pixels,
	pub right: Pixels,
	pub bottom: Pixels,
}

impl Default for Insets {
	fn default() -> Self {
		Insets {
			left: px(220.0),
			top: px(10.0),
			right: px(10.0),
			bottom: px(10.0),
		}
	}
}

/// What the layer tells whoever opened it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewEvent {
	/// The preview moved to this row; the explorer selects it too.
	Navigated(RowId),
	Closed,
}

enum Content {
	/// Waiting on `files.local_path`, then the file.
	Loading,
	Image(PathBuf),
	Text(TextDoc),
	/// The kind icon and metadata.
	Card,
	Failed(SharedString),
}

struct TextDoc {
	lines: Rc<Vec<SharedString>>,
	/// The file is longer than what was read.
	truncated: bool,
	gutter: Pixels,
	scroll: UniformListScrollHandle,
}

struct Open {
	nav: Navigation,
	content: Content,
}

pub struct QuickPreviewLayer {
	focus: FocusHandle,
	/// What had focus before the preview opened, given back on close.
	restore_focus: Option<FocusHandle>,
	open: Option<Open>,
	insets: Insets,
	/// The inspector's width; the content leaves room for it until zoomed.
	inspector_width: Pixels,
	explorer: Option<Arc<dyn ExplorerClient>>,
	zoom: ZoomPan,
	/// Bumped on every load, so a slow one does not overwrite a newer file.
	generation: u64,
	load: Option<Task<()>>,
}

impl EventEmitter<PreviewEvent> for QuickPreviewLayer {}

impl QuickPreviewLayer {
	pub fn build(cx: &mut App) -> Entity<QuickPreviewLayer> {
		cx.new(|cx| QuickPreviewLayer {
			focus: cx.focus_handle(),
			restore_focus: None,
			open: None,
			insets: Insets::default(),
			inspector_width: px(0.0),
			explorer: None,
			zoom: ZoomPan::default(),
			generation: 0,
			load: None,
		})
	}

	pub fn is_open(&self) -> bool {
		self.open.is_some()
	}

	/// The row being previewed.
	pub fn current(&self) -> Option<&Row> {
		self.open.as_ref().map(|open| open.nav.current())
	}

	pub fn set_insets(&mut self, insets: Insets, cx: &mut Context<Self>) {
		self.insets = insets;
		cx.notify();
	}

	/// Keep the content clear of the inspector, `0` when it is hidden.
	pub fn set_inspector_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
		self.inspector_width = width;
		cx.notify();
	}

	/// Resolve local paths through `explorer` instead of the window's clients.
	pub fn set_explorer_client(&mut self, explorer: Arc<dyn ExplorerClient>) {
		self.explorer = Some(explorer);
	}

	/// Space in the explorer: preview the selection, stepping through the selected files, or the
	/// listing when one is selected. Does nothing when nothing selected is listed. Returns
	/// whether it opened.
	pub fn open_selection(
		&mut self,
		source: &dyn RowSource,
		selection: &Selection,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> bool {
		match Navigation::from_selection(source, selection) {
			Some(nav) => {
				self.open(nav, window, cx);
				true
			}
			None => false,
		}
	}

	pub fn open(&mut self, nav: Navigation, window: &mut Window, cx: &mut Context<Self>) {
		if let Some(clients) = WindowCx::get(window, cx).map(|window_cx| window_cx.clients.clone())
		{
			self.explorer = Some(clients.explorer);
		}
		if self.open.is_none() {
			self.restore_focus = window.focused(cx);
		}
		self.open = Some(Open {
			nav,
			content: Content::Loading,
		});
		window.focus(&self.focus, cx);
		self.load(cx);
	}

	pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.open.take().is_none() {
			return;
		}
		self.generation += 1;
		self.load = None;
		self.zoom.reset();
		if let Some(focus) = self.restore_focus.take() {
			window.focus(&focus, cx);
		}
		cx.emit(PreviewEvent::Closed);
		cx.notify();
	}

	/// The explorer's selection moved to `id` on its own: preview that file. Does nothing when
	/// the preview is closed or `id` is not in what it steps through.
	pub fn follow(&mut self, id: RowId, cx: &mut Context<Self>) {
		let Some(open) = self.open.as_mut() else {
			return;
		};
		if open.nav.current().id != id && open.nav.go_to(id) {
			self.load(cx);
		}
	}

	fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
		let Some(open) = self.open.as_mut() else {
			return;
		};
		let moved = if forward {
			open.nav.go_next()
		} else {
			open.nav.go_prev()
		};
		if moved {
			cx.emit(PreviewEvent::Navigated(open.nav.current().id));
			self.load(cx);
		}
	}

	/// Start loading the current row's content.
	fn load(&mut self, cx: &mut Context<Self>) {
		self.generation += 1;
		let generation = self.generation;
		self.load = None;
		self.zoom.reset();
		cx.notify();
		let Some(open) = self.open.as_mut() else {
			return;
		};
		let row = open.nav.current().clone();
		let viewer = viewer_for(&row);
		if viewer == Viewer::Card {
			open.content = Content::Card;
			return;
		}
		open.content = Content::Loading;
		let Some(explorer) = self.explorer.clone() else {
			open.content = Content::Failed("Not connected to the daemon.".into());
			return;
		};
		let resolved = resolve_local_path(explorer, row.sd_path.clone());
		self.load = Some(cx.spawn(async move |this, cx| {
			let resolved = resolved
				.await
				.unwrap_or_else(|_| Err("The path lookup stopped.".to_string()));
			let content = match resolved {
				Err(message) => Content::Failed(message.into()),
				Ok(path) if viewer == Viewer::Image => Content::Image(path),
				Ok(path) => {
					let read = cx
						.background_spawn(async move { read_text_prefix(&path) })
						.await;
					match read {
						Ok((text, truncated)) => {
							let lines = split_lines(&text);
							let digits = lines.len().max(1).to_string().len();
							Content::Text(TextDoc {
								gutter: px(digits as f32 * DIGIT_WIDTH + 24.0),
								lines: Rc::new(lines.into_iter().map(Into::into).collect()),
								truncated,
								scroll: UniformListScrollHandle::new(),
							})
						}
						Err(error) => Content::Failed(error.to_string().into()),
					}
				}
			};
			this.update(cx, |this, cx| {
				if this.generation != generation {
					return;
				}
				if let Some(open) = this.open.as_mut() {
					open.content = content;
					cx.notify();
				}
			})
			.ok();
		}));
	}
}

/// `files.local_path`, answered on a thread of its own with a runtime of its own: the daemon
/// client is a tokio client and gpui's executor is not tokio.
fn resolve_local_path(
	explorer: Arc<dyn ExplorerClient>,
	path: SdPath,
) -> tokio::sync::oneshot::Receiver<Result<PathBuf, String>> {
	let (tx, rx) = tokio::sync::oneshot::channel();
	std::thread::spawn(move || {
		let answer = match tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
		{
			Ok(runtime) => runtime
				.block_on(explorer.local_path(path))
				.map_err(|error| error.to_string()),
			Err(error) => Err(error.to_string()),
		};
		let _ = tx.send(answer);
	});
	rx
}

impl Focusable for QuickPreviewLayer {
	fn focus_handle(&self, _cx: &App) -> FocusHandle {
		self.focus.clone()
	}
}

fn white(alpha: f32) -> Hsla {
	gpui::white().opacity(alpha)
}

/// `1.5 MB`, as the inspector writes sizes.
pub(crate) fn format_size(bytes: u64) -> String {
	const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
	let mut value = bytes as f64;
	let mut unit = 0;
	while value >= 1000.0 && unit < UNITS.len() - 1 {
		value /= 1000.0;
		unit += 1;
	}
	if unit == 0 {
		format!("{bytes} B")
	} else {
		format!("{value:.1} {}", UNITS[unit])
	}
}

impl Render for QuickPreviewLayer {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let Some(open) = self.open.as_ref() else {
			return Empty.into_any_element();
		};
		let row = open.nav.current().clone();
		let has_navigation = open.nav.has_navigation();
		let (can_prev, can_next) = (open.nav.can_prev(), open.nav.can_next());
		let is_image = matches!(open.content, Content::Image(_));
		let zoomed = is_image && self.zoom.is_zoomed();

		// `bg-black/95` over an image, `bg-black/90` otherwise (R-QP-2).
		let background = gpui::black().opacity(if is_image { 0.95 } else { 0.9 });
		// Side padding drops to nothing while zoomed.
		let right_pad = if zoomed {
			px(0.0)
		} else {
			self.inspector_width
		};
		let body = match &open.content {
			Content::Loading => self.render_loading(cx),
			Content::Failed(message) => self.render_failed(message.clone(), cx),
			Content::Card => self.render_card(&row, cx),
			Content::Image(path) => self.render_image(path.clone(), cx),
			Content::Text(_) => self.render_text(cx),
		};

		div()
			.id("quick-preview")
			.key_context(KEY_CONTEXT)
			.track_focus(&self.focus)
			.occlude()
			.absolute()
			.left(self.insets.left)
			.top(self.insets.top)
			.right(self.insets.right)
			.bottom(self.insets.bottom)
			.rounded(px(16.0))
			.overflow_hidden()
			.bg(background)
			.text_color(white(0.9))
			.on_action(cx.listener(|this, _: &ClosePreview, window, cx| this.close(window, cx)))
			.on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.step(false, cx)))
			.on_action(cx.listener(|this, _: &NextFile, _, cx| this.step(true, cx)))
			.on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_by(cx, ZoomPan::zoom_in)))
			.on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_by(cx, ZoomPan::zoom_out)))
			.on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom_by(cx, ZoomPan::reset)))
			// The content, under the header and above the footer.
			.child(
				div()
					.absolute()
					.top_0()
					.left_0()
					.right_0()
					.bottom_0()
					.pt(CONTENT_TOP)
					.pb(CONTENT_BOTTOM)
					.pr(right_pad)
					.child(body),
			)
			.child(self.render_header(&row, has_navigation, can_prev, can_next, cx))
			.child(self.render_footer(has_navigation, right_pad, cx))
			.into_any_element()
	}
}

impl QuickPreviewLayer {
	fn zoom_by(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut ZoomPan)) {
		if matches!(
			self.open.as_ref().map(|open| &open.content),
			Some(Content::Image(_))
		) {
			change(&mut self.zoom);
			cx.notify();
		}
	}

	/// `p-1.5 rounded-md text-white/70`, hover `bg-white/10 text-white`, 30% when disabled.
	fn header_button(
		&self,
		id: &'static str,
		icon: &'static str,
		enabled: bool,
		cx: &mut Context<Self>,
		on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
	) -> impl IntoElement {
		div()
			.id(id)
			.p(px(6.0))
			.rounded(px(6.0))
			.text_color(white(0.7))
			.when(enabled, |button| {
				button
					.cursor_pointer()
					.hover(|style| style.bg(white(0.1)).text_color(white(1.0)))
					.on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
			})
			.when(!enabled, |button| button.opacity(0.3))
			.child(svg().path(icon).size(px(16.0)).flex_none())
	}

	fn render_header(
		&self,
		row: &Row,
		has_navigation: bool,
		can_prev: bool,
		can_next: bool,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		div()
			.absolute()
			.top_0()
			.left_0()
			.right_0()
			.h(HEADER_HEIGHT)
			.px(px(12.0))
			.flex()
			.items_center()
			.gap(px(4.0))
			.when(has_navigation, |header| {
				header
					.child(self.header_button(
						"qp-prev",
						"icons/phosphor/bold/arrow-left.svg",
						can_prev,
						cx,
						|this, _, cx| this.step(false, cx),
					))
					.child(self.header_button(
						"qp-next",
						"icons/phosphor/bold/arrow-right.svg",
						can_next,
						cx,
						|this, _, cx| this.step(true, cx),
					))
					// `mx-1 h-4 w-px bg-white/20`
					.child(div().mx(px(4.0)).w(px(1.0)).h(px(16.0)).bg(white(0.2)))
			})
			.child(
				// `truncate text-sm font-medium text-white/90`, centered.
				div()
					.flex_1()
					.min_w_0()
					.truncate()
					.text_center()
					.text_size(cx.theme().text_sm)
					.font_weight(gpui::FontWeight::MEDIUM)
					.text_color(white(0.9))
					.child(row.name.clone()),
			)
			.child(self.header_button(
				"qp-close",
				"icons/phosphor/bold/x.svg",
				true,
				cx,
				|this, window, cx| this.close(window, cx),
			))
	}

	/// `ESC or Space to close`, and ` · ← / → to navigate` when there is somewhere to go.
	fn render_footer(
		&self,
		has_navigation: bool,
		right_pad: Pixels,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		let key = |text: &'static str| div().text_color(white(0.7)).child(text);
		let dim = |text: &'static str| div().child(text);
		div()
			.absolute()
			.left_0()
			.right_0()
			.bottom_0()
			.pr(right_pad)
			.px(px(24.0))
			.py(px(12.0))
			.flex()
			.justify_center()
			.text_size(cx.theme().text_xs)
			.text_color(white(0.5))
			.child(key("ESC"))
			.child(dim("\u{a0}or\u{a0}"))
			.child(key("Space"))
			.child(dim("\u{a0}to close"))
			.when(has_navigation, |footer| {
				footer
					.child(dim("\u{a0}·\u{a0}"))
					.child(key("←"))
					.child(dim("\u{a0}/\u{a0}"))
					.child(key("→"))
					.child(dim("\u{a0}to navigate"))
			})
	}

	fn centered() -> gpui::Div {
		div()
			.size_full()
			.flex()
			.flex_col()
			.items_center()
			.justify_center()
			.gap(px(12.0))
	}

	fn render_loading(&self, _cx: &mut Context<Self>) -> AnyElement {
		Self::centered()
			.child(
				svg()
					.path("icons/phosphor/bold/circle-notch.svg")
					.size(px(32.0))
					.text_color(white(0.5)),
			)
			.into_any_element()
	}

	/// R-QP-15: the error stays inside the preview.
	fn render_failed(&self, message: SharedString, cx: &mut Context<Self>) -> AnyElement {
		Self::centered()
			.text_size(cx.theme().text_sm)
			.child(
				svg()
					.path("icons/phosphor/bold/warning-circle.svg")
					.size(px(32.0))
					.text_color(white(0.5)),
			)
			.child(
				div()
					.text_color(white(0.9))
					.child("Can\u{2019}t preview this file"),
			)
			.child(div().text_color(white(0.5)).child(message))
			.into_any_element()
	}

	/// The kind icon and metadata for what has no viewer yet.
	fn render_card(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
		// The preview is dark in every theme, so it draws the dark icon set.
		let mode = ThemeMode::Dark;
		let icon: SharedString = match Thumbs::get(cx) {
			Some(provider) => provider.icon(row.kind, row.ext.as_deref(), mode),
			None => Assets::kind(fallback_icon_name(row)).into(),
		};
		let theme = cx.theme();
		let (text_xl, text_sm) = (theme.text_xl, theme.text_sm);
		let kind = format!("{:?}", row.kind);
		let mut details = vec![if row.is_dir {
			"Folder".to_string()
		} else {
			kind
		}];
		if !row.is_dir {
			details.push(format_size(row.size));
		}
		Self::centered()
			.child(img(icon).size(px(160.0)).object_fit(ObjectFit::Contain))
			.child(
				div()
					.text_size(text_xl)
					.font_weight(gpui::FontWeight::MEDIUM)
					.text_color(white(0.9))
					.child(row.name.clone()),
			)
			.child(
				div()
					.text_size(text_sm)
					.text_color(white(0.5))
					.child(details.join(" · ")),
			)
			.child(
				div()
					.text_size(text_sm)
					.text_color(white(0.5))
					.child(format!("Modified {}", row.modified)),
			)
			.into_any_element()
	}

	/// The image `object-fit: contain` in the content area, scaled by the zoom and moved by the
	/// pan (R-QP-8). Drag pans only when zoomed; the wheel zooms.
	fn render_image(&self, path: PathBuf, cx: &mut Context<Self>) -> AnyElement {
		let zoom = self.zoom.zoom();
		let (pan_x, pan_y) = self.zoom.pan();
		let zoomed = self.zoom.is_zoomed();
		let offset = relative((1.0 - zoom) / 2.0);
		let theme = cx.theme();
		let (box_color, hover, ink, text_sm) = (
			theme.app_box.opacity(0.8),
			theme.app_hover,
			theme.ink,
			theme.text_sm,
		);
		let control = move |id: &'static str, icon: &'static str| {
			div()
				.id(id)
				.p(px(8.0))
				.rounded(px(8.0))
				.bg(box_color)
				.text_color(ink)
				.cursor_pointer()
				.hover(move |style| style.bg(hover))
				.child(svg().path(icon).size(px(20.0)).flex_none())
		};

		div()
			.id("qp-image")
			.relative()
			.size_full()
			.when(zoomed, |viewport| {
				if self.zoom.is_dragging() {
					viewport.cursor_grabbing()
				} else {
					viewport.cursor_grab()
				}
			})
			.on_mouse_down(
				MouseButton::Left,
				cx.listener(|this, event: &MouseDownEvent, _, cx| {
					this.zoom
						.begin_drag((f32::from(event.position.x), f32::from(event.position.y)));
					cx.notify();
				}),
			)
			.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
				if event.pressed_button == Some(MouseButton::Left)
					&& this
						.zoom
						.drag_to((f32::from(event.position.x), f32::from(event.position.y)))
				{
					cx.notify();
				}
			}))
			.on_mouse_up(
				MouseButton::Left,
				cx.listener(|this, _: &MouseUpEvent, _, cx| {
					this.zoom.end_drag();
					cx.notify();
				}),
			)
			.on_mouse_up_out(
				MouseButton::Left,
				cx.listener(|this, _: &MouseUpEvent, _, cx| {
					this.zoom.end_drag();
					cx.notify();
				}),
			)
			.on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
				let delta = event.delta.pixel_delta(px(20.0));
				this.zoom.wheel(f32::from(delta.y));
				cx.notify();
			}))
			.child(
				img(path)
					.object_fit(ObjectFit::Contain)
					.absolute()
					.left(offset)
					.top(offset)
					.w(relative(zoom))
					.h(relative(zoom))
					.ml(px(pan_x))
					.mt(px(pan_y))
					.with_fallback(|| {
						div()
							.size_full()
							.flex()
							.items_center()
							.justify_center()
							.text_color(white(0.5))
							.child("Can\u{2019}t load this image")
							.into_any_element()
					}),
			)
			// Zoom controls, top right: `top-4 right-4 flex-col gap-2`.
			.child(
				div()
					.absolute()
					.top(px(16.0))
					.right(px(16.0))
					.flex()
					.flex_col()
					.gap(px(8.0))
					.child(
						control(
							"qp-zoom-in",
							"icons/phosphor/bold/magnifying-glass-plus.svg",
						)
						.on_click(cx.listener(|this, _, _, cx| this.zoom_by(cx, ZoomPan::zoom_in))),
					)
					.child(
						control(
							"qp-zoom-out",
							"icons/phosphor/bold/magnifying-glass-minus.svg",
						)
						.on_click(
							cx.listener(|this, _, _, cx| this.zoom_by(cx, ZoomPan::zoom_out)),
						),
					)
					.when(zoomed, |controls| {
						controls.child(
							control(
								"qp-zoom-reset",
								"icons/phosphor/bold/arrow-counter-clockwise.svg",
							)
							.on_click(
								cx.listener(|this, _, _, cx| this.zoom_by(cx, ZoomPan::reset)),
							),
						)
					}),
			)
			// The percent chip, top left, while zoomed.
			.when(zoomed, |viewport| {
				viewport.child(
					div()
						.absolute()
						.top(px(16.0))
						.left(px(16.0))
						.rounded(px(8.0))
						.bg(box_color)
						.px(px(12.0))
						.py(px(6.0))
						.text_size(text_sm)
						.font_weight(gpui::FontWeight::MEDIUM)
						.text_color(ink)
						.child(format!("{}%", self.zoom.percent())),
				)
			})
			.into_any_element()
	}

	/// The first megabyte as plain monospaced lines with a line-number gutter, no highlighting.
	fn render_text(&self, cx: &mut Context<Self>) -> AnyElement {
		let Some(Content::Text(doc)) = self.open.as_ref().map(|open| &open.content) else {
			return Empty.into_any_element();
		};
		let (count, truncated, scroll, gutter) = (
			doc.lines.len(),
			doc.truncated,
			doc.scroll.clone(),
			doc.gutter,
		);
		let text_sm = cx.theme().text_sm;
		let list = uniform_list(
			"qp-text",
			count,
			cx.processor(move |this, range: Range<usize>, _window, _cx| {
				let Some(Content::Text(doc)) = this.open.as_ref().map(|open| &open.content) else {
					return Vec::new();
				};
				range
					.filter_map(|index| {
						let line = doc.lines.get(index)?.clone();
						Some(
							div()
								.id(("qp-line", index))
								.h(TEXT_LINE_HEIGHT)
								.flex()
								.whitespace_nowrap()
								.child(
									// `pl-2 pr-4 text-gray-450`, right aligned.
									div()
										.w(gutter)
										.flex_none()
										.pr(px(16.0))
										.text_right()
										.text_color(white(0.35))
										.child((index + 1).to_string()),
								)
								.child(div().child(line)),
						)
					})
					.collect()
			}),
		)
		.track_scroll(&scroll)
		.flex_1()
		.min_h_0();

		div()
			.size_full()
			.flex()
			.flex_col()
			.font_family(MONO)
			.text_size(text_sm)
			.text_color(white(0.85))
			.child(list)
			.when(truncated, |viewer| {
				viewer.child(
					div()
						.flex_none()
						.py(px(6.0))
						.px(px(8.0))
						.text_color(white(0.5))
						.child(format!(
							"Showing the first {} of the file.",
							format_size(TEXT_LIMIT)
						)),
				)
			})
			.into_any_element()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn sizes_read_like_the_inspector() {
		assert_eq!(format_size(0), "0 B");
		assert_eq!(format_size(999), "999 B");
		assert_eq!(format_size(1_500), "1.5 KB");
		assert_eq!(format_size(TEXT_LIMIT), "1.0 MB");
	}
}
