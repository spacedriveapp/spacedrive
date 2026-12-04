//! # Appearance
//!
//! Which theme the app draws in. It follows the system's light or dark
//! appearance, and installs both this app's theme and gpui-component's
//! matching mode, which the two must agree on.

use gpui::{App, WindowAppearance};
use gpui_component::ThemeMode;

use sd_native_theme::{Theme, ThemeName};

/// The theme for a system appearance.
pub fn theme_for(appearance: WindowAppearance) -> ThemeName {
	match appearance {
		WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeName::Light,
		WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeName::Dark,
	}
}

/// Make `theme` the app's theme.
pub fn install(theme: ThemeName, cx: &mut App) {
	cx.set_global(Theme::from_tokens(theme));
	let mode = if theme == ThemeName::Light {
		ThemeMode::Light
	} else {
		ThemeMode::Dark
	};
	gpui_component::Theme::change(mode, None, cx);
}
