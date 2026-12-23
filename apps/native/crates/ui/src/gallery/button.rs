//! The gallery's `Button` section: every variant, size and rounding, the
//! disabled and loading states, and the icon and icon-only forms.

use gpui::{
	div, px, AnyElement, App, ElementId, IntoElement, ParentElement as _, SharedString, Styled as _,
};

use sd_native_theme::{ActiveTheme as _, Icon};

use super::Section;
use crate::{Button, ButtonRounding, ButtonSize, ButtonVariant};

use ButtonRounding as R;
use ButtonSize as S;
use ButtonVariant as V;

pub(super) const SECTION: Section = Section {
	title: "Button",
	body,
};

/// What a gallery sample shows besides its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Content {
	Label,
	IconAndLabel(Icon),
	IconOnly(Icon),
}

/// One button in the gallery matrix.
#[derive(Clone, Copy, Debug)]
struct Sample {
	label: &'static str,
	variant: ButtonVariant,
	size: ButtonSize,
	rounding: ButtonRounding,
	content: Content,
	disabled: bool,
	loading: bool,
}

const fn sample(label: &'static str, variant: ButtonVariant) -> Sample {
	Sample {
		label,
		variant,
		size: ButtonSize::Sm,
		rounding: ButtonRounding::Both,
		content: Content::Label,
		disabled: false,
		loading: false,
	}
}

impl Sample {
	const fn size(mut self, size: ButtonSize) -> Self {
		self.size = size;
		self
	}

	const fn rounding(mut self, rounding: ButtonRounding) -> Self {
		self.rounding = rounding;
		self
	}

	const fn content(mut self, content: Content) -> Self {
		self.content = content;
		self
	}

	const fn disabled(mut self) -> Self {
		self.disabled = true;
		self
	}

	const fn loading(mut self) -> Self {
		self.loading = true;
		self
	}

	fn button(&self, id: impl Into<ElementId>) -> Button {
		let button = match self.content {
			Content::Label => Button::new(id, self.label),
			Content::IconAndLabel(icon) => Button::new(id, self.label).icon(icon),
			Content::IconOnly(icon) => Button::icon_only(id, icon),
		};
		button
			.variant(self.variant)
			.size(self.size)
			.rounding(self.rounding)
			.disabled(self.disabled)
			.loading(self.loading)
	}
}

/// The Button matrix, written out case by case so the coverage test fails
/// when a new variant, size or rounding has no sample.
const GALLERY: &[(&str, &[Sample])] = &[
	(
		"variant",
		&[
			sample("default", V::Default),
			sample("subtle", V::Subtle),
			sample("outline", V::Outline),
			sample("dotted", V::Dotted),
			sample("gray", V::Gray),
			sample("accent", V::Accent),
			sample("colored", V::Colored),
			sample("bare", V::Bare),
		],
	),
	(
		"size",
		&[
			sample("icon", V::Gray)
				.size(S::Icon)
				.content(Content::IconOnly(Icon::GearSix)),
			sample("lg", V::Gray).size(S::Lg),
			sample("md", V::Gray).size(S::Md),
			sample("sm", V::Gray).size(S::Sm),
			sample("xs", V::Gray).size(S::Xs),
		],
	),
	(
		"rounding",
		&[
			sample("none", V::Gray).rounding(R::None),
			sample("left", V::Gray).rounding(R::Left),
			sample("right", V::Gray).rounding(R::Right),
			sample("both", V::Gray).rounding(R::Both),
			sample("full", V::Gray).rounding(R::Full),
		],
	),
	(
		"disabled",
		&[
			sample("default", V::Default).disabled(),
			sample("subtle", V::Subtle).disabled(),
			sample("outline", V::Outline).disabled(),
			sample("dotted", V::Dotted).disabled(),
			sample("gray", V::Gray).disabled(),
			sample("accent", V::Accent).disabled(),
			sample("colored", V::Colored).disabled(),
			sample("bare", V::Bare).disabled(),
		],
	),
	(
		"loading",
		&[
			sample("Saving", V::Default).loading(),
			sample("Saving", V::Gray).loading(),
			sample("Saving", V::Accent).loading(),
			sample("loading", V::Gray)
				.size(S::Icon)
				.content(Content::IconOnly(Icon::GearSix))
				.loading(),
		],
	),
	(
		"icon",
		&[
			sample("Settings", V::Default).content(Content::IconAndLabel(Icon::GearSix)),
			sample("Settings", V::Gray).content(Content::IconAndLabel(Icon::GearSix)),
			sample("Info", V::Accent).content(Content::IconAndLabel(Icon::Info)),
			sample("default", V::Default)
				.size(S::Icon)
				.content(Content::IconOnly(Icon::GearSix)),
			sample("subtle", V::Subtle)
				.size(S::Icon)
				.content(Content::IconOnly(Icon::GearSix)),
			sample("accent", V::Accent)
				.size(S::Icon)
				.rounding(R::Full)
				.content(Content::IconOnly(Icon::Info)),
		],
	),
];

/// The Button matrix: one captioned row per `GALLERY` row.
fn body(cx: &App) -> AnyElement {
	let theme = cx.theme();
	div()
		.flex()
		.flex_col()
		.gap(px(10.0))
		.children(GALLERY.iter().map(|(row, samples)| {
			div()
				.flex()
				.items_center()
				.gap(px(8.0))
				.child(
					div()
						.w(px(64.0))
						.flex_none()
						.text_size(theme.text_xs)
						.text_color(theme.ink_faint)
						.child(*row),
				)
				.children(samples.iter().enumerate().map(|(index, sample)| {
					sample.button(SharedString::from(format!("button-{row}-{index}")))
				}))
		}))
		.into_any_element()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_variant_is_shown() {
		// One arm per variant and no wildcard, so a new variant stops this
		// compiling until it has a sample in the `variant` row.
		let (_, row) = GALLERY[0];
		for variant in ButtonVariant::ALL {
			let label = match variant {
				V::Default => "default",
				V::Subtle => "subtle",
				V::Outline => "outline",
				V::Dotted => "dotted",
				V::Gray => "gray",
				V::Accent => "accent",
				V::Colored => "colored",
				V::Bare => "bare",
			};
			assert!(
				row.iter()
					.any(|s| s.variant == *variant && s.label == label && !s.disabled),
				"{variant:?} is missing from the gallery's variant row"
			);
		}
	}

	#[test]
	fn gallery_covers_every_variant_size_rounding_and_state() {
		let samples: Vec<&Sample> = GALLERY.iter().flat_map(|(_, row)| row.iter()).collect();
		for variant in ButtonVariant::ALL {
			assert!(
				samples.iter().any(|s| s.variant == *variant),
				"no gallery sample for variant {}",
				variant.web_name()
			);
			assert!(
				samples.iter().any(|s| s.variant == *variant && s.disabled),
				"no disabled gallery sample for variant {}",
				variant.web_name()
			);
		}
		for size in ButtonSize::ALL {
			assert!(
				samples.iter().any(|s| s.size == *size),
				"no gallery sample for size {}",
				size.web_name()
			);
		}
		for rounding in ButtonRounding::ALL {
			assert!(
				samples.iter().any(|s| s.rounding == *rounding),
				"no gallery sample for rounding {}",
				rounding.web_name()
			);
		}
		assert!(samples.iter().any(|s| s.loading));
		assert!(samples
			.iter()
			.any(|s| matches!(s.content, Content::IconAndLabel(_))));
		assert!(samples
			.iter()
			.any(|s| matches!(s.content, Content::IconOnly(_))));
	}
}
