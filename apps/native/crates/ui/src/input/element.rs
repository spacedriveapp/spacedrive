//! The element that shapes and paints a [`TextInput`]'s line: text or
//! placeholder, the IME underline, the selection and the cursor, scrolled
//! so the cursor stays in view. It registers the field's input handler.

use gpui::{
	fill, point, px, relative, size, App, Bounds, ContentMask, Element, ElementId,
	ElementInputHandler, Entity, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
	PaintQuad, Pixels, ShapedLine, Style, TextAlign, TextRun, UnderlineStyle, Window,
};

use sd_native_theme::ActiveTheme as _;

use super::TextInput;

/// The caret's width.
const CURSOR_WIDTH: Pixels = px(1.5);

pub(super) struct TextElement {
	input: Entity<TextInput>,
}

impl TextElement {
	pub fn new(input: Entity<TextInput>) -> Self {
		TextElement { input }
	}
}

pub(super) struct PrepaintState {
	line: Option<ShapedLine>,
	cursor: Option<PaintQuad>,
	selection: Option<PaintQuad>,
	scroll_x: Pixels,
}

impl IntoElement for TextElement {
	type Element = Self;

	fn into_element(self) -> Self::Element {
		self
	}
}

impl Element for TextElement {
	type RequestLayoutState = ();
	type PrepaintState = PrepaintState;

	fn id(&self) -> Option<ElementId> {
		None
	}

	fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
		None
	}

	fn request_layout(
		&mut self,
		_id: Option<&GlobalElementId>,
		_inspector_id: Option<&InspectorElementId>,
		window: &mut Window,
		cx: &mut App,
	) -> (LayoutId, Self::RequestLayoutState) {
		let mut style = Style::default();
		style.size.width = relative(1.).into();
		style.size.height = window.line_height().into();
		(window.request_layout(style, [], cx), ())
	}

	fn prepaint(
		&mut self,
		_id: Option<&GlobalElementId>,
		_inspector_id: Option<&InspectorElementId>,
		bounds: Bounds<Pixels>,
		_request_layout: &mut Self::RequestLayoutState,
		window: &mut Window,
		cx: &mut App,
	) -> Self::PrepaintState {
		let theme = cx.theme();
		let (ink_faint, accent) = (theme.ink_faint, theme.accent);
		let input = self.input.read(cx);
		let content = input.buffer.text().to_owned();
		let selected = input.buffer.selected();
		let cursor = input.buffer.cursor();
		let marked = input.buffer.marked();
		let mut scroll_x = input.scroll_x;
		let style = window.text_style();

		let (display, color) = if content.is_empty() {
			(input.placeholder.clone(), ink_faint)
		} else {
			(content.into(), style.color)
		};
		let run = TextRun {
			len: display.len(),
			font: style.font(),
			color,
			background_color: None,
			underline: None,
			strikethrough: None,
		};
		let runs = match marked.filter(|_| !input.buffer.text().is_empty()) {
			Some(marked) => [
				TextRun {
					len: marked.start,
					..run.clone()
				},
				TextRun {
					len: marked.end - marked.start,
					underline: Some(UnderlineStyle {
						color: Some(color),
						thickness: px(1.0),
						wavy: false,
					}),
					..run.clone()
				},
				TextRun {
					len: display.len() - marked.end,
					..run
				},
			]
			.into_iter()
			.filter(|run| run.len > 0)
			.collect(),
			None => vec![run],
		};
		let font_size = style.font_size.to_pixels(window.rem_size());
		let line = window
			.text_system()
			.shape_line(display, font_size, &runs, None);

		// Keep the cursor inside the field.
		let cursor_x = if input.buffer.text().is_empty() {
			px(0.0)
		} else {
			line.x_for_index(cursor)
		};
		let width = bounds.size.width;
		if cursor_x - scroll_x > width - CURSOR_WIDTH {
			scroll_x = cursor_x - width + CURSOR_WIDTH;
		} else if cursor_x < scroll_x {
			scroll_x = cursor_x;
		}
		let max_scroll = (line.width() + CURSOR_WIDTH - width).max(px(0.0));
		scroll_x = scroll_x.min(max_scroll).max(px(0.0));

		let left = bounds.left() - scroll_x;
		let (selection, cursor) = if selected.is_empty() {
			(
				None,
				Some(fill(
					Bounds::new(
						point(left + cursor_x, bounds.top()),
						size(CURSOR_WIDTH, bounds.size.height),
					),
					accent,
				)),
			)
		} else {
			(
				Some(fill(
					Bounds::from_corners(
						point(left + line.x_for_index(selected.start), bounds.top()),
						point(left + line.x_for_index(selected.end), bounds.bottom()),
					),
					accent.opacity(0.35),
				)),
				None,
			)
		};
		PrepaintState {
			line: Some(line),
			cursor,
			selection,
			scroll_x,
		}
	}

	fn paint(
		&mut self,
		_id: Option<&GlobalElementId>,
		_inspector_id: Option<&InspectorElementId>,
		bounds: Bounds<Pixels>,
		_request_layout: &mut Self::RequestLayoutState,
		prepaint: &mut Self::PrepaintState,
		window: &mut Window,
		cx: &mut App,
	) {
		let focus_handle = self.input.read(cx).focus_handle.clone();
		window.handle_input(
			&focus_handle,
			ElementInputHandler::new(bounds, self.input.clone()),
			cx,
		);
		let Some(line) = prepaint.line.take() else {
			return;
		};
		let scroll_x = prepaint.scroll_x;
		let focused = focus_handle.is_focused(window);
		let line_height = window.line_height();
		window.with_content_mask(Some(ContentMask { bounds }), |window| {
			if focused {
				if let Some(selection) = prepaint.selection.take() {
					window.paint_quad(selection);
				}
			}
			let origin = point(bounds.left() - scroll_x, bounds.top());
			let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
			if focused {
				if let Some(cursor) = prepaint.cursor.take() {
					window.paint_quad(cursor);
				}
			}
		});
		self.input.update(cx, |input, _cx| {
			input.last_layout = Some(line);
			input.last_bounds = Some(bounds);
			input.scroll_x = scroll_x;
		});
	}
}
