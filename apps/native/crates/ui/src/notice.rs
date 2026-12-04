//! `Notice`: a centered block that says what the window is waiting on or why
//! it cannot go on. It fills an empty pane, so a state with nothing else to
//! show still reads as deliberate.

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, px, AnyElement, App, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString,
	Styled as _, Window,
};
use smallvec::SmallVec;

use sd_native_theme::{ActiveTheme as _, Icon};

use crate::Glyph;

/// How the notice is tinted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeTone {
	/// Waiting or informational.
	#[default]
	Quiet,
	/// Something failed and the person has to act.
	Error,
}

#[derive(IntoElement)]
pub struct Notice {
	icon: Icon,
	title: SharedString,
	body: Option<SharedString>,
	detail: Vec<SharedString>,
	tone: NoticeTone,
	children: SmallVec<[AnyElement; 2]>,
}

impl Notice {
	pub fn new(icon: Icon, title: impl Into<SharedString>) -> Self {
		Notice {
			icon,
			title: title.into(),
			body: None,
			detail: Vec::new(),
			tone: NoticeTone::default(),
			children: SmallVec::new(),
		}
	}

	/// One or two sentences under the title.
	pub fn body(mut self, body: impl Into<SharedString>) -> Self {
		self.body = Some(body.into());
		self
	}

	/// Lines shown verbatim in a monospace block, such as a log tail.
	pub fn detail(mut self, lines: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
		self.detail = lines.into_iter().map(Into::into).collect();
		self
	}

	pub fn tone(mut self, tone: NoticeTone) -> Self {
		self.tone = tone;
		self
	}
}

impl ParentElement for Notice {
	fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
		self.children.extend(elements);
	}
}

impl RenderOnce for Notice {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let icon_color = match self.tone {
			NoticeTone::Quiet => theme.ink_faint,
			NoticeTone::Error => theme.status_error,
		};
		div()
			.flex()
			.flex_col()
			.items_center()
			.gap(px(10.0))
			.w_full()
			.max_w(px(520.0))
			.px(px(24.0))
			.child(Glyph::new(self.icon).size(px(28.0)).color(icon_color))
			.child(
				div()
					.text_size(theme.text_base)
					.font_weight(FontWeight::SEMIBOLD)
					.text_color(theme.ink)
					.child(self.title),
			)
			.when_some(self.body, |notice, body| {
				notice.child(
					div()
						.text_size(theme.text_sm)
						.text_color(theme.ink_dull)
						.text_center()
						.child(body),
				)
			})
			.when(!self.detail.is_empty(), |notice| {
				notice.child(
					div()
						.w_full()
						.mt(px(4.0))
						.p(px(10.0))
						.rounded(theme.radius_md)
						.border_1()
						.border_color(theme.app_line)
						.bg(theme.app_dark_box)
						// Menlo ships with every macOS; elsewhere the theme font stands in.
						.when(cfg!(target_os = "macos"), |block| {
							block.font_family("Menlo")
						})
						.text_size(theme.text_tiny)
						.text_color(theme.ink_dull)
						.flex()
						.flex_col()
						.children(self.detail.into_iter().map(|line| div().child(line))),
				)
			})
			.when(!self.children.is_empty(), |notice| {
				notice.child(
					div()
						.mt(px(6.0))
						.flex()
						.gap(px(8.0))
						.children(self.children),
				)
			})
	}
}
