//! `Glyph`: one of the bundled icons, tinted with the current text color or
//! a theme color.

use gpui::{svg, App, Hsla, IntoElement, Pixels, RenderOnce, Styled as _, Window};

use sd_native_theme::{ActiveTheme as _, Icon};

#[derive(IntoElement)]
pub struct Glyph {
	icon: Icon,
	size: Option<Pixels>,
	color: Option<Hsla>,
}

impl Glyph {
	pub fn new(icon: Icon) -> Self {
		Glyph {
			icon,
			size: None,
			color: None,
		}
	}

	pub fn size(mut self, size: Pixels) -> Self {
		self.size = Some(size);
		self
	}

	pub fn color(mut self, color: Hsla) -> Self {
		self.color = Some(color);
		self
	}
}

impl RenderOnce for Glyph {
	fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let size = self.size.unwrap_or(theme.text_base);
		svg()
			.path(self.icon.path())
			.size(size)
			.flex_none()
			.text_color(self.color.unwrap_or(theme.ink_dull))
	}
}
