//! # spaceui-tokens
//!
//! SpaceUI's design tokens as Rust constants, generated from the CSS the React
//! interface renders with:
//!
//! - the `--color-*` variables of the seven themes in `@spacedrive/tokens`
//!   0.2.3, each theme resolved over the `@theme` base it inherits from;
//! - the spacing, radius, text size and line height, and shadow scales as
//!   Tailwind v4.1 resolves them: a `@spacedrive/tokens` value where it sets
//!   one, otherwise the default in `tailwindcss` 4.1.18 `theme.css`.
//!
//! The CSS is vendored byte for byte under `upstream/`, and `src/generated.rs`
//! is produced from it by `tests/generate.rs`, which fails when the checked-in
//! output is stale. Every token carries the `file:line` it came from. Nothing
//! here needs Node to build, and the crate has no dependencies.
//!
//! Colors stay in CSS units (degrees and percent); [`Hsl::normalized`] gives
//! the 0 to 1 triple gpui's `Hsla` takes. Lengths stay in the unit the CSS
//! uses; [`Length::px`] resolves `rem` against [`ROOT_FONT_SIZE_PX`].

use std::fmt;

// Generated output is laid out by tests/generate.rs, not rustfmt, so the
// freshness check compares bytes the generator alone controls.
#[rustfmt::skip]
mod generated;

pub use generated::*;

/// The root font size `rem` resolves against. The React CSS sets no root font
/// size, so it is the browser default.
pub const ROOT_FONT_SIZE_PX: f32 = 16.0;

/// Where a token was declared: a file under `upstream/` and a 1-based line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Source {
	pub file: &'static str,
	pub line: u32,
}

impl fmt::Display for Source {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}:{}", self.file, self.line)
	}
}

/// A CSS `hsl(h, s%, l%)` color in CSS units: degrees and percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hsl {
	pub h: f32,
	pub s: f32,
	pub l: f32,
}

impl Hsl {
	/// `[h, s, l]` scaled to 0 to 1, the form gpui's `Hsla` takes.
	pub const fn normalized(self) -> [f32; 3] {
		[self.h / 360.0, self.s / 100.0, self.l / 100.0]
	}
}

/// One theme's value for a color variable, and where it was declared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorToken {
	pub value: Hsl,
	pub source: Source,
}

/// A CSS length in the unit its source uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
	Px(f32),
	Rem(f32),
}

impl Length {
	/// The length in pixels, with `rem` resolved against [`ROOT_FONT_SIZE_PX`].
	pub const fn px(self) -> f32 {
		match self {
			Length::Px(px) => px,
			Length::Rem(rem) => rem * ROOT_FONT_SIZE_PX,
		}
	}
}

/// A length variable such as `--radius-md` or `--spacing`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LengthToken {
	/// The CSS variable, such as `--radius-md`.
	pub name: &'static str,
	pub value: Length,
	pub source: Source,
}

/// A `--text-*` size with the `--text-*--line-height` Tailwind pairs with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextToken {
	/// The CSS variable, such as `--text-sm`.
	pub name: &'static str,
	pub size: Length,
	pub size_source: Source,
	/// The line height as a multiple of the font size. `None` when neither
	/// source declares one, so the utility sets only the font size and the line
	/// height is inherited.
	pub line_height: Option<f32>,
	pub line_height_source: Option<Source>,
}

/// An sRGB color with alpha, as in `rgb(0 0 0 / 0.1)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
	pub r: u8,
	pub g: u8,
	pub b: u8,
	pub a: f32,
}

/// One layer of a CSS `box-shadow`, with every length in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowLayer {
	pub inset: bool,
	pub x: f32,
	pub y: f32,
	pub blur: f32,
	pub spread: f32,
	pub color: Rgba,
}

/// A `--shadow-*` variable: its CSS text and its parsed layers, first layer on top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowToken {
	/// The CSS variable, such as `--shadow-md`.
	pub name: &'static str,
	/// The value exactly as the source declares it.
	pub css: &'static str,
	pub layers: &'static [ShadowLayer],
	pub source: Source,
}

const fn src(file: &'static str, line: u32) -> Source {
	Source { file, line }
}

const fn color(h: f32, s: f32, l: f32, file: &'static str, line: u32) -> ColorToken {
	ColorToken {
		value: Hsl { h, s, l },
		source: src(file, line),
	}
}

/// `[x, y, blur, spread]` in pixels, `[r, g, b]` and alpha.
const fn layer(inset: bool, lengths: [f32; 4], rgb: [u8; 3], a: f32) -> ShadowLayer {
	let [x, y, blur, spread] = lengths;
	let [r, g, b] = rgb;
	ShadowLayer {
		inset,
		x,
		y,
		blur,
		spread,
		color: Rgba { r, g, b, a },
	}
}
