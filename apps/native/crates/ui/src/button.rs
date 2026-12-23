//! `Button` from `@spacedrive/primitives` 0.2.3 (`src/Button.tsx`): every
//! variant, size and rounding of its `buttonStyles`, the disabled and loading
//! states, and the icon and icon-only forms. Values are the Tailwind v4.1
//! utilities resolved against the SpaceUI theme; the tests pin each one.
//!
//! Where several classes set one property, the winner is the one Tailwind
//! emits later, not the one written later: `text-xs` beats `text-sm`,
//! `font-normal` beats `font-medium`, and every `rounding` beats `dotted`'s
//! `rounded`.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
	div, percentage, px, svg, transparent_black, Animation, AnimationExt as _, AnyElement, App,
	BoxShadow, ClickEvent, Corners, ElementId, FontWeight, Hsla, InteractiveElement as _,
	IntoElement, ParentElement as _, Pixels, RenderOnce, Rgba, SharedString,
	StatefulInteractiveElement as _, Styled as _, Transformation, Window,
};

use sd_native_theme::{ActiveTheme as _, Icon, Theme};

/// One of the web component's cva props: the enum, its `ALL` list and the
/// web value of each case, from one list so `ALL` can't fall behind.
macro_rules! prop {
    ($(#[$meta:meta])* $name:ident {
        $($(#[$case_meta:meta])* $case:ident => $web:literal,)*
    }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum $name {
            $($(#[$case_meta])* $case,)*
        }

        impl $name {
            /// Every value, in `Button.tsx` order.
            pub const ALL: &'static [$name] = &[$($name::$case,)*];

            /// The web prop's value.
            pub const fn web_name(self) -> &'static str {
                match self {
                    $($name::$case => $web,)*
                }
            }
        }
    };
}

prop! {
	/// The web component's `variant` prop (Button.tsx:46-72).
	ButtonVariant {
		/// Transparent, `app-line` hairline; fills on hover.
		#[default]
		Default => "default",
		/// Borderless until hovered.
		Subtle => "subtle",
		/// `sidebar-line` border only.
		Outline => "outline",
		/// Dashed `sidebar-line` border, faint small text.
		Dotted => "dotted",
		/// Solid `app-button` fill.
		Gray => "gray",
		/// Accent fill, white label, shadow.
		Accent => "accent",
		/// White label on a `status-error` fill: the danger button.
		Colored => "colored",
		/// No variant classes, only the base.
		Bare => "bare",
	}
}

prop! {
	/// The web component's `size` prop (Button.tsx:39-45).
	ButtonSize {
		/// Square padding for an icon-only button.
		Icon => "icon",
		Lg => "lg",
		Md => "md",
		#[default]
		Sm => "sm",
		Xs => "xs",
	}
}

prop! {
	/// The web component's `rounding` prop (Button.tsx:73-79).
	ButtonRounding {
		None => "none",
		/// Rounded on the left, square on the right: the left of a group.
		Left => "left",
		/// Square on the left, rounded on the right: the right of a group.
		Right => "right",
		#[default]
		Both => "both",
		Full => "full",
	}
}

/// `--spacing: 0.25rem` (tailwindcss 4.1 theme.css:277).
const SPACING: f32 = 4.0;

const fn spacing(steps: f32) -> Pixels {
	px(steps * SPACING)
}

/// `--text-xs--line-height: calc(1 / 0.75)` (theme.css:300). SpaceUI
/// overrides the sizes, not these ratios.
const LEADING_XS: f32 = 1.0 / 0.75;
/// `--text-sm--line-height: calc(1.25 / 0.875)` (theme.css:302).
const LEADING_SM: f32 = 1.25 / 0.875;
/// `--text-base--line-height: calc(1.5 / 1)` (theme.css:304).
const LEADING_BASE: f32 = 1.5;

/// `--radius-xl: 0.75rem` (theme.css:353); SpaceUI does not override it.
const RADIUS_XL: Pixels = px(12.0);
/// `rounded-full` is `calc(infinity * 1px)`; gpui's own `rounded_full`.
const RADIUS_FULL: Pixels = px(9999.0);

/// `border` (Button.tsx:33).
const BORDER_WIDTH: Pixels = px(1.0);
/// `gap-1.5` (Button.tsx:33).
const GAP: Pixels = spacing(1.5);
/// `disabled:opacity-70` and the loading `opacity-70` (Button.tsx:34,95).
pub(crate) const INERT_OPACITY: f32 = 0.7;
/// `hover:brightness-110` (Button.tsx:65), and `colored`'s hover per HRN-3.
const HOVER_BRIGHTNESS: f32 = 1.1;
/// `animate-spin`: `spin 1s linear infinite` (theme.css:390).
const SPIN: Duration = Duration::from_secs(1);

/// A font size and the line height Tailwind pairs with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Font {
	pub size: Pixels,
	pub leading: f32,
}

impl Font {
	pub fn line_height(self) -> Pixels {
		self.size * self.leading
	}
}

/// The box and type a size and variant resolve to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Metrics {
	pub padding_x: Pixels,
	pub padding_y: Pixels,
	/// `None` inherits, as `size="icon"` sets no text size.
	pub font: Option<Font>,
	pub weight: FontWeight,
}

#[cfg(test)]
impl Metrics {
	/// The border-box height around content of `content` height.
	pub fn height(self, content: Pixels) -> Pixels {
		content + self.padding_y * 2.0 + BORDER_WIDTH * 2.0
	}
}

pub(crate) fn metrics(size: ButtonSize, variant: ButtonVariant, theme: &Theme) -> Metrics {
	let sm = Font {
		size: theme.text_sm,
		leading: LEADING_SM,
	};
	let xs = Font {
		size: theme.text_xs,
		leading: LEADING_XS,
	};
	let mut metrics = match size {
		ButtonSize::Icon => Metrics {
			padding_x: spacing(1.0),
			padding_y: spacing(1.0),
			font: None,
			weight: FontWeight::MEDIUM,
		},
		// `text-md` is not a v4 utility; HRN-3 G-VIS-18 makes `lg` 16px.
		ButtonSize::Lg => Metrics {
			padding_x: spacing(3.0),
			padding_y: spacing(1.5),
			font: Some(Font {
				size: theme.text_base,
				leading: LEADING_BASE,
			}),
			weight: FontWeight::MEDIUM,
		},
		ButtonSize::Md => Metrics {
			padding_x: spacing(2.5),
			padding_y: spacing(1.5),
			font: Some(sm),
			weight: FontWeight::MEDIUM,
		},
		ButtonSize::Sm => Metrics {
			padding_x: spacing(2.0),
			padding_y: spacing(0.5),
			font: Some(sm),
			weight: FontWeight::MEDIUM,
		},
		ButtonSize::Xs => Metrics {
			padding_x: spacing(1.5),
			padding_y: spacing(0.5),
			font: Some(xs),
			weight: FontWeight::NORMAL,
		},
	};
	// `dotted`'s `text-xs` is emitted after `text-sm` and `text-base`, so it
	// wins at every size; its `font-medium` loses to `xs`'s `font-normal`.
	if variant == ButtonVariant::Dotted {
		metrics.font = Some(xs);
	}
	metrics
}

impl ButtonRounding {
	/// `rounded-l-md`/`rounded-r-md` read `--radius-md`, which SpaceUI sets
	/// to 6px (tokens theme.css:70).
	pub(crate) fn corners(self, theme: &Theme) -> Corners<Pixels> {
		let md = theme.radius_md;
		let (left, right) = match self {
			ButtonRounding::None => (px(0.0), px(0.0)),
			ButtonRounding::Left => (md, px(0.0)),
			ButtonRounding::Right => (px(0.0), md),
			ButtonRounding::Both => (RADIUS_XL, RADIUS_XL),
			ButtonRounding::Full => (RADIUS_FULL, RADIUS_FULL),
		};
		Corners {
			top_left: left,
			bottom_left: left,
			top_right: right,
			bottom_right: right,
		}
	}
}

/// A variant's colors at rest, hovered and pressed. `None` means the class
/// sets nothing: text inherits, a border falls back to the text color
/// (preflight's `currentColor`), and a background stays transparent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
	pub text: Option<Hsla>,
	pub bg: Option<Hsla>,
	pub border: Option<Hsla>,
	pub dashed: bool,
	pub hover_bg: Option<Hsla>,
	pub hover_border: Option<Hsla>,
	pub active_bg: Option<Hsla>,
	pub active_border: Option<Hsla>,
}

const QUIET: Palette = Palette {
	text: None,
	bg: None,
	border: None,
	dashed: false,
	hover_bg: None,
	hover_border: None,
	active_bg: None,
	active_border: None,
};

pub(crate) fn palette(variant: ButtonVariant, theme: &Theme) -> Palette {
	match variant {
		ButtonVariant::Default => Palette {
			bg: Some(transparent_black()),
			border: Some(theme.app_line.opacity(0.8)),
			hover_bg: Some(theme.app_hover),
			hover_border: Some(theme.app_line),
			active_bg: Some(theme.app_selected),
			active_border: Some(theme.app_line),
			..QUIET
		},
		ButtonVariant::Subtle => Palette {
			border: Some(transparent_black()),
			hover_border: Some(theme.app_line.opacity(0.5)),
			active_bg: Some(theme.app_box.opacity(0.3)),
			active_border: Some(theme.app_line),
			..QUIET
		},
		ButtonVariant::Outline => Palette {
			border: Some(theme.sidebar_line.opacity(0.6)),
			hover_border: Some(theme.sidebar_line),
			active_border: Some(theme.sidebar_line.opacity(0.3)),
			..QUIET
		},
		ButtonVariant::Dotted => Palette {
			text: Some(theme.ink_faint),
			border: Some(theme.sidebar_line.opacity(0.7)),
			dashed: true,
			hover_bg: Some(theme.sidebar_selected.opacity(0.05)),
			hover_border: Some(theme.sidebar_line),
			..QUIET
		},
		ButtonVariant::Gray => Palette {
			text: Some(theme.ink),
			bg: Some(theme.app_button),
			border: Some(theme.app_line.opacity(0.5)),
			hover_bg: Some(theme.app_hover),
			hover_border: Some(theme.app_line.opacity(0.7)),
			..QUIET
		},
		ButtonVariant::Accent => filled(theme.accent, theme),
		// React sets no fill, so a lone `colored` button is invisible (HRN-3
		// G-DLG-1, G-VIS-4); its callers fill it with `status-error`.
		ButtonVariant::Colored => filled(theme.status_error, theme),
		ButtonVariant::Bare => QUIET,
	}
}

/// A white label on `fill`, brightened on hover.
fn filled(fill: Hsla, theme: &Theme) -> Palette {
	Palette {
		text: Some(theme.white),
		bg: Some(fill),
		border: Some(fill),
		hover_bg: Some(brighten(fill, HOVER_BRIGHTNESS)),
		hover_border: Some(brighten(fill, HOVER_BRIGHTNESS)),
		..QUIET
	}
}

/// CSS `brightness()`: each sRGB channel times `amount`, clamped.
pub(crate) fn brighten(color: Hsla, amount: f32) -> Hsla {
	let rgba = Rgba::from(color);
	Hsla::from(Rgba {
		r: (rgba.r * amount).min(1.0),
		g: (rgba.g * amount).min(1.0),
		b: (rgba.b * amount).min(1.0),
		a: rgba.a,
	})
}

/// `shadow-md shadow-app-shade/10` for `accent`, `shadow-sm` (Tailwind's
/// default `rgb(0 0 0 / 0.1)`) for `colored` (theme.css:360-361).
pub(crate) fn shadows(variant: ButtonVariant, theme: &Theme) -> Vec<BoxShadow> {
	let layer = |y: f32, blur: f32, spread: f32, color: Hsla| {
		BoxShadow::new(px(0.0), px(y), color)
			.blur_radius(px(blur))
			.spread_radius(px(spread))
	};
	match variant {
		ButtonVariant::Accent => {
			let color = theme.app_shade.opacity(0.1);
			vec![layer(4.0, 6.0, -1.0, color), layer(2.0, 4.0, -2.0, color)]
		}
		ButtonVariant::Colored => {
			let color = theme.black.opacity(0.1);
			vec![layer(1.0, 3.0, 0.0, color), layer(1.0, 2.0, -1.0, color)]
		}
		ButtonVariant::Default
		| ButtonVariant::Subtle
		| ButtonVariant::Outline
		| ButtonVariant::Dotted
		| ButtonVariant::Gray
		| ButtonVariant::Bare => Vec::new(),
	}
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Button {
	id: ElementId,
	label: Option<SharedString>,
	icon: Option<Icon>,
	variant: ButtonVariant,
	size: ButtonSize,
	rounding: ButtonRounding,
	disabled: bool,
	loading: bool,
	on_click: Option<ClickHandler>,
}

impl Button {
	pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
		Button {
			id: id.into(),
			label: Some(label.into()),
			icon: None,
			variant: ButtonVariant::default(),
			size: ButtonSize::default(),
			rounding: ButtonRounding::default(),
			disabled: false,
			loading: false,
			on_click: None,
		}
	}

	/// A button that is only a glyph; pair it with `ButtonSize::Icon`.
	pub fn icon_only(id: impl Into<ElementId>, icon: Icon) -> Self {
		Button {
			label: None,
			icon: Some(icon),
			..Button::new(id, "")
		}
	}

	/// A glyph before the label.
	pub fn icon(mut self, icon: Icon) -> Self {
		self.icon = Some(icon);
		self
	}

	pub fn variant(mut self, variant: ButtonVariant) -> Self {
		self.variant = variant;
		self
	}

	pub fn size(mut self, size: ButtonSize) -> Self {
		self.size = size;
		self
	}

	pub fn rounding(mut self, rounding: ButtonRounding) -> Self {
		self.rounding = rounding;
		self
	}

	/// Dimmed, and takes no clicks and no hover.
	pub fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	/// Disabled, with a spinner in place of the glyph.
	pub fn loading(mut self, loading: bool) -> Self {
		self.loading = loading;
		self
	}

	pub fn on_click(
		mut self,
		handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
	) -> Self {
		self.on_click = Some(Box::new(handler));
		self
	}
}

impl RenderOnce for Button {
	fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
		let theme = cx.theme();
		let inherited = window.text_style();
		let metrics = metrics(self.size, self.variant, theme);
		let palette = palette(self.variant, theme);
		let shadows = shadows(self.variant, theme);
		let corners = self.rounding.corners(theme);

		let text_color = palette.text.unwrap_or(inherited.color);
		// Phosphor's React icons default to `1em`.
		let glyph_size = metrics
			.font
			.map(|font| font.size)
			.unwrap_or_else(|| inherited.font_size.to_pixels(window.rem_size()));
		let inert = self.disabled || self.loading;

		let leading: Option<AnyElement> = if self.loading {
			Some(
				glyph(Icon::CircleNotch, glyph_size, text_color)
					.with_animation("spinner", Animation::new(SPIN).repeat(), |glyph, turn| {
						glyph.with_transformation(Transformation::rotate(percentage(turn)))
					})
					.into_any_element(),
			)
		} else {
			self.icon
				.map(|icon| glyph(icon, glyph_size, text_color).into_any_element())
		};

		let button = div()
			.id(self.id)
			.flex()
			.items_center()
			.justify_center()
			.gap(GAP)
			.px(metrics.padding_x)
			.py(metrics.padding_y)
			.rounded_tl(corners.top_left)
			.rounded_tr(corners.top_right)
			.rounded_br(corners.bottom_right)
			.rounded_bl(corners.bottom_left)
			.border(BORDER_WIDTH)
			.border_color(palette.border.unwrap_or(text_color))
			.when(palette.dashed, |button| button.border_dashed())
			.text_color(text_color)
			.font_weight(metrics.weight)
			.when_some(metrics.font, |button, font| {
				button.text_size(font.size).line_height(font.line_height())
			})
			.when_some(palette.bg, |button, bg| button.bg(bg))
			.when(!shadows.is_empty(), |button| button.shadow(shadows));

		let button = if inert {
			button.opacity(INERT_OPACITY)
		} else {
			button
				.cursor_pointer()
				.hover(move |style| {
					let style = match palette.hover_bg {
						Some(bg) => style.bg(bg),
						None => style,
					};
					match palette.hover_border {
						Some(border) => style.border_color(border),
						None => style,
					}
				})
				.active(move |style| {
					let style = match palette.active_bg {
						Some(bg) => style.bg(bg),
						None => style,
					};
					match palette.active_border {
						Some(border) => style.border_color(border),
						None => style,
					}
				})
				.when_some(self.on_click, |button, on_click| button.on_click(on_click))
		};

		button.children(leading).children(self.label)
	}
}

fn glyph(icon: Icon, size: Pixels, color: Hsla) -> gpui::Svg {
	svg()
		.path(icon.path())
		.size(size)
		.flex_none()
		.text_color(color)
}

#[cfg(test)]
mod tests {
	use super::*;

	use ButtonRounding as R;
	use ButtonSize as S;
	use ButtonVariant as V;

	fn theme() -> Theme {
		Theme::dark()
	}

	fn close(actual: Pixels, expected: f32) -> bool {
		(f32::from(actual) - expected).abs() < 1e-3
	}

	#[test]
	fn sizes_match_the_traced_tailwind_values() {
		let theme = theme();
		// (size, px, py, font, line height, weight, height)
		let cases = [
			(S::Lg, 12.0, 6.0, 16.0, 24.0, 500.0, 38.0),
			(S::Md, 10.0, 6.0, 12.8, 12.8 * 1.25 / 0.875, 500.0, 32.285_7),
			(S::Sm, 8.0, 2.0, 12.8, 12.8 * 1.25 / 0.875, 500.0, 24.285_7),
			(S::Xs, 6.0, 2.0, 12.0, 16.0, 400.0, 22.0),
		];
		for (size, padding_x, padding_y, font, line_height, weight, height) in cases {
			let m = metrics(size, V::Default, &theme);
			let f = m.font.unwrap();
			assert!(close(m.padding_x, padding_x), "{size:?} px");
			assert!(close(m.padding_y, padding_y), "{size:?} py");
			assert!(close(f.size, font), "{size:?} font");
			assert!(close(f.line_height(), line_height), "{size:?} leading");
			assert_eq!(m.weight, FontWeight(weight), "{size:?} weight");
			assert!(close(m.height(f.line_height()), height), "{size:?} height");
		}
	}

	#[test]
	fn icon_size_is_square_padded_and_inherits_type() {
		let m = metrics(S::Icon, V::Default, &theme());
		assert!(close(m.padding_x, 4.0) && close(m.padding_y, 4.0));
		assert_eq!(m.font, None);
		assert_eq!(m.weight, FontWeight::MEDIUM);
		// A 16px glyph: 16 + 2 * 4 + 2 * 1.
		assert!(close(m.height(px(16.0)), 26.0));
	}

	#[test]
	fn dotted_text_is_xs_at_every_size() {
		let theme = theme();
		for size in ButtonSize::ALL {
			let m = metrics(*size, V::Dotted, &theme);
			assert_eq!(m.font.unwrap().size, theme.text_xs, "{size:?}");
		}
		assert_eq!(metrics(S::Sm, V::Dotted, &theme).weight, FontWeight::MEDIUM);
		assert_eq!(metrics(S::Xs, V::Dotted, &theme).weight, FontWeight::NORMAL);
	}

	#[test]
	fn roundings_match_the_traced_radii() {
		let theme = theme();
		assert!(close(theme.radius_md, 6.0));
		let cases = [
			(R::None, [0.0, 0.0, 0.0, 0.0]),
			(R::Left, [6.0, 0.0, 0.0, 6.0]),
			(R::Right, [0.0, 6.0, 6.0, 0.0]),
			(R::Both, [12.0, 12.0, 12.0, 12.0]),
			(R::Full, [9999.0, 9999.0, 9999.0, 9999.0]),
		];
		for (rounding, [tl, tr, br, bl]) in cases {
			let c = rounding.corners(&theme);
			assert!(
				close(c.top_left, tl)
					&& close(c.top_right, tr)
					&& close(c.bottom_right, br)
					&& close(c.bottom_left, bl),
				"{rounding:?}"
			);
		}
	}

	#[test]
	fn inert_opacity_is_seventy_percent() {
		assert_eq!(INERT_OPACITY, 0.7);
	}

	#[test]
	fn palettes_use_the_traced_tokens() {
		let t = theme();
		let default = palette(V::Default, &t);
		assert_eq!(default.border, Some(t.app_line.opacity(0.8)));
		assert_eq!(default.hover_bg, Some(t.app_hover));
		assert_eq!(default.active_bg, Some(t.app_selected));

		let subtle = palette(V::Subtle, &t);
		assert_eq!(subtle.hover_border, Some(t.app_line.opacity(0.5)));
		assert_eq!(subtle.active_bg, Some(t.app_box.opacity(0.3)));

		let outline = palette(V::Outline, &t);
		assert_eq!(outline.border, Some(t.sidebar_line.opacity(0.6)));
		assert_eq!(outline.active_border, Some(t.sidebar_line.opacity(0.3)));

		let dotted = palette(V::Dotted, &t);
		assert!(dotted.dashed);
		assert_eq!(dotted.text, Some(t.ink_faint));
		assert_eq!(dotted.hover_bg, Some(t.sidebar_selected.opacity(0.05)));

		let gray = palette(V::Gray, &t);
		assert_eq!(gray.bg, Some(t.app_button));
		assert_eq!(gray.hover_border, Some(t.app_line.opacity(0.7)));

		let accent = palette(V::Accent, &t);
		assert_eq!(accent.bg, Some(t.accent));
		assert_eq!(accent.hover_bg, Some(brighten(t.accent, 1.1)));

		let colored = palette(V::Colored, &t);
		assert_eq!(colored.bg, Some(t.status_error));
		assert_eq!(colored.text, Some(t.white));

		assert_eq!(palette(V::Bare, &t), QUIET);
	}

	#[test]
	fn brighten_scales_srgb_channels_and_clamps() {
		let t = theme();
		let gray = Hsla::from(Rgba {
			r: 0.5,
			g: 0.5,
			b: 0.5,
			a: 1.0,
		});
		let lit = Rgba::from(brighten(gray, 1.1));
		assert!((lit.r - 0.55).abs() < 1e-3 && (lit.b - 0.55).abs() < 1e-3);
		let white = Rgba::from(brighten(t.white, 1.1));
		assert!((white.r - 1.0).abs() < 1e-3 && (white.g - 1.0).abs() < 1e-3);
	}

	#[test]
	fn shadows_match_tailwind_shadow_sm_and_md() {
		let t = theme();
		let md = shadows(V::Accent, &t);
		assert_eq!(md.len(), 2);
		assert!(close(md[0].offset.y, 4.0) && close(md[0].blur_radius, 6.0));
		assert!(close(md[0].spread_radius, -1.0));
		assert!(close(md[1].offset.y, 2.0) && close(md[1].blur_radius, 4.0));
		assert!(close(md[1].spread_radius, -2.0));
		assert_eq!(md[0].color, t.app_shade.opacity(0.1));
		let sm = shadows(V::Colored, &t);
		assert!(close(sm[0].offset.y, 1.0) && close(sm[0].blur_radius, 3.0));
		assert!(close(sm[1].offset.y, 1.0) && close(sm[1].blur_radius, 2.0));
		assert!(close(sm[1].spread_radius, -1.0));
		assert!(shadows(V::Gray, &t).is_empty());
	}
}
