//! Every generated color equals the hand-vendored `sd-native-theme` tokens.
//!
//! The one token `sd-native-theme` lacks is `--color-app-overlay-shade`, which
//! only the light theme declares; this crate keeps it. Any other difference
//! fails, listed with the source line the generated value came from.

use sd_native_theme::ThemeName as Vendored;
use spaceui_tokens::{ThemeColors, ThemeName};

/// The tokens `sd-native-theme` leaves out on purpose.
const NOT_VENDORED: [&str; 1] = ["app-overlay-shade"];

fn vendored(theme: ThemeName) -> Vendored {
	match theme {
		ThemeName::Dark => Vendored::Dark,
		ThemeName::Light => Vendored::Light,
		ThemeName::Midnight => Vendored::Midnight,
		ThemeName::Mocha => Vendored::Mocha,
		ThemeName::Noir => Vendored::Noir,
		ThemeName::Nord => Vendored::Nord,
		ThemeName::Slate => Vendored::Slate,
	}
}

#[test]
fn the_same_seven_themes() {
	assert_eq!(ThemeName::ALL.len(), Vendored::ALL.len());
	for (ours, theirs) in ThemeName::ALL.iter().zip(Vendored::ALL) {
		assert_eq!(vendored(*ours), theirs);
	}
}

#[test]
fn every_color_matches_sd_native_theme() {
	let mut mismatches = Vec::new();
	let mut compared = 0;
	for theme in ThemeName::ALL {
		let ours = theme.colors().entries();
		let theirs = vendored(theme).tokens().entries();
		for (name, hsla) in theirs {
			let Some((_, token)) = ours.iter().find(|(n, _)| *n == name) else {
				mismatches.push(format!("{theme:?} {name}: missing from spaceui-tokens"));
				continue;
			};
			let Some(token) = token else {
				mismatches.push(format!("{theme:?} {name}: unset in spaceui-tokens"));
				continue;
			};
			compared += 1;
			let [h, s, l] = token.value.normalized();
			if [h, s, l, 1.0] != [hsla.h, hsla.s, hsla.l, hsla.a] {
				mismatches.push(format!(
					"{theme:?} {name}: generated {:?} from {} but sd-native-theme has {hsla:?}",
					token.value, token.source
				));
			}
		}
		for (name, token) in ours {
			let vendored_has_it = theirs.iter().any(|(n, _)| *n == name);
			if !vendored_has_it && !NOT_VENDORED.contains(&name) {
				mismatches.push(format!(
					"{theme:?} {name}: not in sd-native-theme ({token:?})"
				));
			}
		}
	}
	assert!(
		mismatches.is_empty(),
		"{} mismatches:\n{}",
		mismatches.len(),
		mismatches.join("\n")
	);
	assert_eq!(compared, 7 * 48, "7 themes x 48 tokens");
}

#[test]
fn overlay_shade_is_kept() {
	let light = ThemeColors::LIGHT
		.app_overlay_shade
		.expect("light declares overlay-shade");
	assert_eq!(
		[light.value.h, light.value.s, light.value.l],
		[235.0, 15.0, 95.0]
	);
	assert_eq!(
		light.source.to_string(),
		"upstream/spacedrive-tokens-0.2.3/src/css/themes/light.css:25"
	);
	for theme in ThemeName::ALL {
		if theme != ThemeName::Light {
			assert_eq!(theme.colors().app_overlay_shade, None, "{theme:?}");
		}
	}
}
