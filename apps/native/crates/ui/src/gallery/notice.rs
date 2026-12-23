//! The gallery's `Notice` section: one sample per tone.

use gpui::{div, px, AnyElement, App, IntoElement, ParentElement as _, Styled as _};

use sd_native_theme::Icon;

use super::Section;
use crate::{Button, Notice, NoticeTone};

pub(super) const SECTION: Section = Section {
	title: "Notice",
	body,
};

/// Every tone, in the order the gallery shows them.
const TONES: [NoticeTone; 2] = [NoticeTone::Quiet, NoticeTone::Error];

/// The sample for a tone. The match has no wildcard, so a new tone stops
/// this compiling until it has one.
fn sample(tone: NoticeTone) -> Notice {
	match tone {
		NoticeTone::Quiet => {
			Notice::new(Icon::CircleNotch, "Quiet").body("Waiting on something that will arrive.")
		}
		NoticeTone::Error => Notice::new(Icon::WarningCircle, "Error")
			.tone(NoticeTone::Error)
			.body("Something failed; the detail says what.")
			.detail(["first line of output", "last line of output"])
			.child(Button::new("notice-action", "Action")),
	}
}

fn body(_cx: &App) -> AnyElement {
	div()
		.flex()
		.flex_wrap()
		.gap(px(24.0))
		.children(TONES.into_iter().map(sample))
		.into_any_element()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_tone_is_shown() {
		for tone in [NoticeTone::Quiet, NoticeTone::Error] {
			match tone {
				NoticeTone::Quiet | NoticeTone::Error => {}
			}
			assert!(
				TONES.contains(&tone),
				"{tone:?} is missing from the gallery"
			);
		}
	}
}
