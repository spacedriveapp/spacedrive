//! # Theme tokens
//!
//! Color tokens vendored from `@spacedrive/tokens` 0.2.3 (npm integrity
//! `sha512-AozHOoDjyx08R7hn6mvXAxGNMobro7XjsPML59fAP6e+E/ZRiOSuDCh9s6xgUgsH+iiOBkv52Em9QAR4LT47iQ==`),
//! the package the React interface uses. Field names are the CSS variable
//! names without the `--color-` prefix, with `-` as `_`, so a change upstream
//! is a one-line diff here. A theme that overrides only part of the palette
//! in CSS inherits the rest from the dark base, so every theme here carries
//! every token.
//!
//! `--color-app-overlay-shade` exists only in the light theme upstream and the
//! interface never reads it, so it is left out.

use gpui::Hsla;

/// A CSS `hsl(h, s%, l%)` triple as gpui's normalized [`Hsla`].
const fn hsl(h: f32, s: f32, l: f32) -> Hsla {
	Hsla {
		h: h / 360.0,
		s: s / 100.0,
		l: l / 100.0,
		a: 1.0,
	}
}

/// The seven themes the tokens package ships.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeName {
	Dark,
	Light,
	Midnight,
	Mocha,
	Noir,
	Nord,
	Slate,
}

impl ThemeName {
	pub const ALL: [ThemeName; 7] = [
		ThemeName::Dark,
		ThemeName::Light,
		ThemeName::Midnight,
		ThemeName::Mocha,
		ThemeName::Noir,
		ThemeName::Nord,
		ThemeName::Slate,
	];

	pub const fn tokens(self) -> Tokens {
		match self {
			ThemeName::Dark => Tokens::dark(),
			ThemeName::Light => Tokens::light(),
			ThemeName::Midnight => Tokens::midnight(),
			ThemeName::Mocha => Tokens::mocha(),
			ThemeName::Noir => Tokens::noir(),
			ThemeName::Nord => Tokens::nord(),
			ThemeName::Slate => Tokens::slate(),
		}
	}
}

/// Every color token, one field per CSS variable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
	pub accent: Hsla,
	pub accent_faint: Hsla,
	pub accent_deep: Hsla,
	pub ink: Hsla,
	pub ink_dull: Hsla,
	pub ink_faint: Hsla,
	pub app: Hsla,
	pub app_box: Hsla,
	pub app_dark_box: Hsla,
	pub app_darker_box: Hsla,
	pub app_light_box: Hsla,
	pub app_overlay: Hsla,
	pub app_input: Hsla,
	pub app_focus: Hsla,
	pub app_line: Hsla,
	pub app_divider: Hsla,
	pub app_button: Hsla,
	pub app_selected: Hsla,
	pub app_selected_item: Hsla,
	pub app_hover: Hsla,
	pub app_active: Hsla,
	pub app_shade: Hsla,
	pub app_frame: Hsla,
	pub app_slider: Hsla,
	pub app_explorer_scrollbar: Hsla,
	pub sidebar: Hsla,
	pub sidebar_box: Hsla,
	pub sidebar_line: Hsla,
	pub sidebar_ink: Hsla,
	pub sidebar_ink_dull: Hsla,
	pub sidebar_ink_faint: Hsla,
	pub sidebar_divider: Hsla,
	pub sidebar_button: Hsla,
	pub sidebar_selected: Hsla,
	pub sidebar_shade: Hsla,
	pub menu: Hsla,
	pub menu_line: Hsla,
	pub menu_ink: Hsla,
	pub menu_faint: Hsla,
	pub menu_hover: Hsla,
	pub menu_selected: Hsla,
	pub menu_shade: Hsla,
	pub status_success: Hsla,
	pub status_warning: Hsla,
	pub status_error: Hsla,
	pub status_info: Hsla,
	pub black: Hsla,
	pub white: Hsla,
}

impl Tokens {
	/// Token names (without the `--color-` prefix) paired with their values, in declaration order.
	pub fn entries(&self) -> [(&'static str, Hsla); 48] {
		[
			("accent", self.accent),
			("accent-faint", self.accent_faint),
			("accent-deep", self.accent_deep),
			("ink", self.ink),
			("ink-dull", self.ink_dull),
			("ink-faint", self.ink_faint),
			("app", self.app),
			("app-box", self.app_box),
			("app-dark-box", self.app_dark_box),
			("app-darker-box", self.app_darker_box),
			("app-light-box", self.app_light_box),
			("app-overlay", self.app_overlay),
			("app-input", self.app_input),
			("app-focus", self.app_focus),
			("app-line", self.app_line),
			("app-divider", self.app_divider),
			("app-button", self.app_button),
			("app-selected", self.app_selected),
			("app-selected-item", self.app_selected_item),
			("app-hover", self.app_hover),
			("app-active", self.app_active),
			("app-shade", self.app_shade),
			("app-frame", self.app_frame),
			("app-slider", self.app_slider),
			("app-explorer-scrollbar", self.app_explorer_scrollbar),
			("sidebar", self.sidebar),
			("sidebar-box", self.sidebar_box),
			("sidebar-line", self.sidebar_line),
			("sidebar-ink", self.sidebar_ink),
			("sidebar-ink-dull", self.sidebar_ink_dull),
			("sidebar-ink-faint", self.sidebar_ink_faint),
			("sidebar-divider", self.sidebar_divider),
			("sidebar-button", self.sidebar_button),
			("sidebar-selected", self.sidebar_selected),
			("sidebar-shade", self.sidebar_shade),
			("menu", self.menu),
			("menu-line", self.menu_line),
			("menu-ink", self.menu_ink),
			("menu-faint", self.menu_faint),
			("menu-hover", self.menu_hover),
			("menu-selected", self.menu_selected),
			("menu-shade", self.menu_shade),
			("status-success", self.status_success),
			("status-warning", self.status_warning),
			("status-error", self.status_error),
			("status-info", self.status_info),
			("black", self.black),
			("white", self.white),
		]
	}

	pub const fn dark() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 64.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(235.0, 35.0, 92.0),
			ink_dull: hsl(235.0, 10.0, 70.0),
			ink_faint: hsl(235.0, 10.0, 55.0),
			app: hsl(235.0, 15.0, 13.0),
			app_box: hsl(235.0, 15.0, 18.0),
			app_dark_box: hsl(235.0, 15.0, 15.0),
			app_darker_box: hsl(235.0, 16.0, 11.0),
			app_light_box: hsl(235.0, 15.0, 34.0),
			app_overlay: hsl(235.0, 15.0, 17.0),
			app_input: hsl(235.0, 15.0, 20.0),
			app_focus: hsl(235.0, 15.0, 10.0),
			app_line: hsl(235.0, 15.0, 23.0),
			app_divider: hsl(235.0, 15.0, 5.0),
			app_button: hsl(235.0, 15.0, 17.0),
			app_selected: hsl(235.0, 15.0, 24.0),
			app_selected_item: hsl(235.0, 15.0, 18.0),
			app_hover: hsl(235.0, 15.0, 19.0),
			app_active: hsl(235.0, 15.0, 30.0),
			app_shade: hsl(235.0, 15.0, 0.0),
			app_frame: hsl(235.0, 15.0, 25.0),
			app_slider: hsl(235.0, 15.0, 20.0),
			app_explorer_scrollbar: hsl(235.0, 20.0, 25.0),
			sidebar: hsl(235.0, 15.0, 7.0),
			sidebar_box: hsl(235.0, 15.0, 16.0),
			sidebar_line: hsl(235.0, 15.0, 23.0),
			sidebar_ink: hsl(235.0, 15.0, 92.0),
			sidebar_ink_dull: hsl(235.0, 10.0, 70.0),
			sidebar_ink_faint: hsl(235.0, 10.0, 55.0),
			sidebar_divider: hsl(235.0, 15.0, 17.0),
			sidebar_button: hsl(235.0, 15.0, 18.0),
			sidebar_selected: hsl(235.0, 15.0, 24.0),
			sidebar_shade: hsl(235.0, 15.0, 23.0),
			menu: hsl(235.0, 15.0, 10.0),
			menu_line: hsl(235.0, 15.0, 14.0),
			menu_ink: hsl(235.0, 25.0, 92.0),
			menu_faint: hsl(235.0, 5.0, 80.0),
			menu_hover: hsl(235.0, 15.0, 30.0),
			menu_selected: hsl(235.0, 5.0, 30.0),
			menu_shade: hsl(235.0, 5.0, 0.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}

	pub const fn light() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 67.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(235.0, 5.0, 25.0),
			ink_dull: hsl(235.0, 5.0, 40.0),
			ink_faint: hsl(235.0, 5.0, 60.0),
			app: hsl(235.0, 5.0, 100.0),
			app_box: hsl(235.0, 5.0, 98.0),
			app_dark_box: hsl(235.0, 5.0, 97.0),
			app_darker_box: hsl(235.0, 5.0, 95.0),
			app_light_box: hsl(235.0, 5.0, 100.0),
			app_overlay: hsl(235.0, 5.0, 100.0),
			app_input: hsl(235.0, 5.0, 100.0),
			app_focus: hsl(235.0, 5.0, 98.0),
			app_line: hsl(235.0, 5.0, 90.0),
			app_divider: hsl(235.0, 5.0, 80.0),
			app_button: hsl(235.0, 5.0, 100.0),
			app_selected: hsl(235.0, 5.0, 93.0),
			app_selected_item: hsl(235.0, 5.0, 96.0),
			app_hover: hsl(235.0, 5.0, 97.0),
			app_active: hsl(235.0, 5.0, 87.0),
			app_shade: hsl(235.0, 15.0, 50.0),
			app_frame: hsl(0.0, 0.0, 100.0),
			app_slider: hsl(235.0, 5.0, 95.0),
			app_explorer_scrollbar: hsl(235.0, 5.0, 75.0),
			sidebar: hsl(235.0, 5.0, 96.0),
			sidebar_box: hsl(235.0, 5.0, 100.0),
			sidebar_line: hsl(235.0, 10.0, 85.0),
			sidebar_ink: hsl(235.0, 5.0, 25.0),
			sidebar_ink_dull: hsl(235.0, 5.0, 35.0),
			sidebar_ink_faint: hsl(235.0, 5.0, 45.0),
			sidebar_divider: hsl(235.0, 15.0, 93.0),
			sidebar_button: hsl(235.0, 15.0, 100.0),
			sidebar_selected: hsl(235.0, 10.0, 80.0),
			sidebar_shade: hsl(235.0, 15.0, 100.0),
			menu: hsl(235.0, 5.0, 98.0),
			menu_line: hsl(235.0, 5.0, 95.0),
			menu_ink: hsl(235.0, 5.0, 20.0),
			menu_faint: hsl(235.0, 5.0, 80.0),
			menu_hover: hsl(235.0, 15.0, 20.0),
			menu_selected: hsl(235.0, 5.0, 30.0),
			menu_shade: hsl(235.0, 5.0, 0.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}

	pub const fn midnight() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 64.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(240.0, 20.0, 88.0),
			ink_dull: hsl(240.0, 8.0, 65.0),
			ink_faint: hsl(240.0, 8.0, 50.0),
			app: hsl(240.0, 25.0, 8.0),
			app_box: hsl(240.0, 20.0, 12.0),
			app_dark_box: hsl(240.0, 25.0, 9.0),
			app_darker_box: hsl(240.0, 28.0, 6.0),
			app_light_box: hsl(240.0, 20.0, 24.0),
			app_overlay: hsl(240.0, 25.0, 11.0),
			app_input: hsl(240.0, 20.0, 14.0),
			app_focus: hsl(240.0, 25.0, 6.0),
			app_line: hsl(240.0, 20.0, 16.0),
			app_divider: hsl(240.0, 25.0, 3.0),
			app_button: hsl(240.0, 20.0, 16.0),
			app_selected: hsl(240.0, 20.0, 20.0),
			app_selected_item: hsl(240.0, 20.0, 12.0),
			app_hover: hsl(240.0, 20.0, 18.0),
			app_active: hsl(240.0, 20.0, 22.0),
			app_shade: hsl(240.0, 25.0, 0.0),
			app_frame: hsl(240.0, 20.0, 18.0),
			app_slider: hsl(240.0, 20.0, 14.0),
			app_explorer_scrollbar: hsl(240.0, 25.0, 20.0),
			sidebar: hsl(240.0, 30.0, 4.0),
			sidebar_box: hsl(240.0, 25.0, 8.0),
			sidebar_line: hsl(240.0, 20.0, 15.0),
			sidebar_ink: hsl(240.0, 20.0, 88.0),
			sidebar_ink_dull: hsl(240.0, 8.0, 65.0),
			sidebar_ink_faint: hsl(240.0, 8.0, 50.0),
			sidebar_divider: hsl(240.0, 25.0, 9.0),
			sidebar_button: hsl(240.0, 25.0, 10.0),
			sidebar_selected: hsl(240.0, 25.0, 16.0),
			sidebar_shade: hsl(240.0, 20.0, 15.0),
			menu: hsl(240.0, 25.0, 6.0),
			menu_line: hsl(240.0, 20.0, 10.0),
			menu_ink: hsl(240.0, 20.0, 88.0),
			menu_faint: hsl(240.0, 5.0, 75.0),
			menu_hover: hsl(240.0, 20.0, 22.0),
			menu_selected: hsl(240.0, 10.0, 22.0),
			menu_shade: hsl(240.0, 10.0, 0.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}

	pub const fn mocha() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 64.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(25.0, 15.0, 88.0),
			ink_dull: hsl(25.0, 10.0, 65.0),
			ink_faint: hsl(25.0, 8.0, 50.0),
			app: hsl(25.0, 18.0, 10.0),
			app_box: hsl(25.0, 16.0, 14.0),
			app_dark_box: hsl(25.0, 18.0, 11.0),
			app_darker_box: hsl(25.0, 20.0, 8.0),
			app_light_box: hsl(25.0, 15.0, 24.0),
			app_overlay: hsl(25.0, 16.0, 13.0),
			app_input: hsl(25.0, 16.0, 16.0),
			app_focus: hsl(25.0, 20.0, 8.0),
			app_line: hsl(25.0, 15.0, 20.0),
			app_divider: hsl(25.0, 20.0, 6.0),
			app_button: hsl(25.0, 15.0, 19.0),
			app_selected: hsl(25.0, 15.0, 23.0),
			app_selected_item: hsl(25.0, 16.0, 14.0),
			app_hover: hsl(25.0, 15.0, 21.0),
			app_active: hsl(25.0, 15.0, 25.0),
			app_shade: hsl(25.0, 20.0, 3.0),
			app_frame: hsl(25.0, 15.0, 21.0),
			app_slider: hsl(25.0, 16.0, 16.0),
			app_explorer_scrollbar: hsl(25.0, 15.0, 24.0),
			sidebar: hsl(25.0, 20.0, 7.0),
			sidebar_box: hsl(25.0, 18.0, 11.0),
			sidebar_line: hsl(25.0, 15.0, 18.0),
			sidebar_ink: hsl(25.0, 15.0, 88.0),
			sidebar_ink_dull: hsl(25.0, 10.0, 65.0),
			sidebar_ink_faint: hsl(25.0, 8.0, 50.0),
			sidebar_divider: hsl(25.0, 20.0, 9.0),
			sidebar_button: hsl(25.0, 18.0, 12.0),
			sidebar_selected: hsl(25.0, 18.0, 20.0),
			sidebar_shade: hsl(25.0, 20.0, 3.0),
			menu: hsl(25.0, 20.0, 8.0),
			menu_line: hsl(25.0, 16.0, 13.0),
			menu_ink: hsl(25.0, 15.0, 88.0),
			menu_faint: hsl(25.0, 10.0, 70.0),
			menu_hover: hsl(25.0, 15.0, 22.0),
			menu_selected: hsl(25.0, 15.0, 24.0),
			menu_shade: hsl(25.0, 20.0, 3.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}

	pub const fn noir() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 64.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(0.0, 0.0, 90.0),
			ink_dull: hsl(0.0, 0.0, 70.0),
			ink_faint: hsl(0.0, 0.0, 50.0),
			app: hsl(0.0, 0.0, 3.0),
			app_box: hsl(0.0, 0.0, 8.0),
			app_dark_box: hsl(0.0, 0.0, 5.0),
			app_darker_box: hsl(0.0, 0.0, 2.0),
			app_light_box: hsl(0.0, 0.0, 18.0),
			app_overlay: hsl(0.0, 0.0, 7.0),
			app_input: hsl(0.0, 0.0, 10.0),
			app_focus: hsl(0.0, 0.0, 2.0),
			app_line: hsl(0.0, 0.0, 14.0),
			app_divider: hsl(0.0, 0.0, 0.0),
			app_button: hsl(0.0, 0.0, 12.0),
			app_selected: hsl(0.0, 0.0, 16.0),
			app_selected_item: hsl(0.0, 0.0, 8.0),
			app_hover: hsl(0.0, 0.0, 14.0),
			app_active: hsl(0.0, 0.0, 18.0),
			app_shade: hsl(0.0, 0.0, 0.0),
			app_frame: hsl(0.0, 0.0, 14.0),
			app_slider: hsl(0.0, 0.0, 10.0),
			app_explorer_scrollbar: hsl(0.0, 0.0, 18.0),
			sidebar: hsl(0.0, 0.0, 0.0),
			sidebar_box: hsl(0.0, 0.0, 4.0),
			sidebar_line: hsl(0.0, 0.0, 12.0),
			sidebar_ink: hsl(0.0, 0.0, 90.0),
			sidebar_ink_dull: hsl(0.0, 0.0, 70.0),
			sidebar_ink_faint: hsl(0.0, 0.0, 50.0),
			sidebar_divider: hsl(0.0, 0.0, 5.0),
			sidebar_button: hsl(0.0, 0.0, 6.0),
			sidebar_selected: hsl(0.0, 0.0, 12.0),
			sidebar_shade: hsl(0.0, 0.0, 0.0),
			menu: hsl(0.0, 0.0, 2.0),
			menu_line: hsl(0.0, 0.0, 8.0),
			menu_ink: hsl(0.0, 0.0, 90.0),
			menu_faint: hsl(0.0, 0.0, 70.0),
			menu_hover: hsl(0.0, 0.0, 16.0),
			menu_selected: hsl(0.0, 0.0, 18.0),
			menu_shade: hsl(0.0, 0.0, 0.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}

	pub const fn nord() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 64.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(220.0, 15.0, 90.0),
			ink_dull: hsl(220.0, 12.0, 70.0),
			ink_faint: hsl(220.0, 10.0, 55.0),
			app: hsl(220.0, 18.0, 12.0),
			app_box: hsl(220.0, 16.0, 16.0),
			app_dark_box: hsl(220.0, 18.0, 13.0),
			app_darker_box: hsl(220.0, 20.0, 10.0),
			app_light_box: hsl(220.0, 15.0, 26.0),
			app_overlay: hsl(220.0, 16.0, 15.0),
			app_input: hsl(220.0, 16.0, 18.0),
			app_focus: hsl(220.0, 20.0, 10.0),
			app_line: hsl(220.0, 15.0, 22.0),
			app_divider: hsl(220.0, 20.0, 8.0),
			app_button: hsl(220.0, 15.0, 21.0),
			app_selected: hsl(220.0, 15.0, 25.0),
			app_selected_item: hsl(220.0, 16.0, 16.0),
			app_hover: hsl(220.0, 15.0, 23.0),
			app_active: hsl(220.0, 15.0, 27.0),
			app_shade: hsl(220.0, 20.0, 5.0),
			app_frame: hsl(220.0, 15.0, 23.0),
			app_slider: hsl(220.0, 16.0, 18.0),
			app_explorer_scrollbar: hsl(220.0, 15.0, 26.0),
			sidebar: hsl(220.0, 20.0, 9.0),
			sidebar_box: hsl(220.0, 18.0, 13.0),
			sidebar_line: hsl(220.0, 15.0, 20.0),
			sidebar_ink: hsl(220.0, 15.0, 90.0),
			sidebar_ink_dull: hsl(220.0, 12.0, 70.0),
			sidebar_ink_faint: hsl(220.0, 10.0, 55.0),
			sidebar_divider: hsl(220.0, 20.0, 11.0),
			sidebar_button: hsl(220.0, 18.0, 14.0),
			sidebar_selected: hsl(220.0, 18.0, 22.0),
			sidebar_shade: hsl(220.0, 20.0, 5.0),
			menu: hsl(220.0, 20.0, 10.0),
			menu_line: hsl(220.0, 16.0, 15.0),
			menu_ink: hsl(220.0, 15.0, 90.0),
			menu_faint: hsl(220.0, 10.0, 70.0),
			menu_hover: hsl(220.0, 15.0, 24.0),
			menu_selected: hsl(220.0, 15.0, 26.0),
			menu_shade: hsl(220.0, 20.0, 5.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}

	pub const fn slate() -> Self {
		Tokens {
			accent: hsl(208.0, 100.0, 57.0),
			accent_faint: hsl(208.0, 100.0, 64.0),
			accent_deep: hsl(208.0, 100.0, 47.0),
			ink: hsl(220.0, 10.0, 88.0),
			ink_dull: hsl(220.0, 5.0, 65.0),
			ink_faint: hsl(220.0, 5.0, 50.0),
			app: hsl(220.0, 8.0, 9.0),
			app_box: hsl(220.0, 8.0, 13.0),
			app_dark_box: hsl(220.0, 10.0, 10.0),
			app_darker_box: hsl(220.0, 10.0, 7.0),
			app_light_box: hsl(220.0, 8.0, 22.0),
			app_overlay: hsl(220.0, 8.0, 12.0),
			app_input: hsl(220.0, 8.0, 15.0),
			app_focus: hsl(220.0, 10.0, 7.0),
			app_line: hsl(220.0, 8.0, 18.0),
			app_divider: hsl(220.0, 10.0, 4.0),
			app_button: hsl(220.0, 8.0, 17.0),
			app_selected: hsl(220.0, 8.0, 21.0),
			app_selected_item: hsl(220.0, 8.0, 13.0),
			app_hover: hsl(220.0, 8.0, 19.0),
			app_active: hsl(220.0, 8.0, 23.0),
			app_shade: hsl(220.0, 10.0, 0.0),
			app_frame: hsl(220.0, 8.0, 19.0),
			app_slider: hsl(220.0, 8.0, 15.0),
			app_explorer_scrollbar: hsl(220.0, 8.0, 22.0),
			sidebar: hsl(220.0, 10.0, 6.0),
			sidebar_box: hsl(220.0, 8.0, 10.0),
			sidebar_line: hsl(220.0, 8.0, 16.0),
			sidebar_ink: hsl(220.0, 10.0, 88.0),
			sidebar_ink_dull: hsl(220.0, 5.0, 65.0),
			sidebar_ink_faint: hsl(220.0, 5.0, 50.0),
			sidebar_divider: hsl(220.0, 10.0, 8.0),
			sidebar_button: hsl(220.0, 8.0, 11.0),
			sidebar_selected: hsl(220.0, 10.0, 18.0),
			sidebar_shade: hsl(220.0, 10.0, 0.0),
			menu: hsl(220.0, 10.0, 7.0),
			menu_line: hsl(220.0, 8.0, 12.0),
			menu_ink: hsl(220.0, 10.0, 88.0),
			menu_faint: hsl(220.0, 5.0, 70.0),
			menu_hover: hsl(220.0, 8.0, 20.0),
			menu_selected: hsl(220.0, 8.0, 22.0),
			menu_shade: hsl(220.0, 10.0, 0.0),
			status_success: hsl(142.0, 76.0, 36.0),
			status_warning: hsl(38.0, 92.0, 50.0),
			status_error: hsl(0.0, 84.0, 60.0),
			status_info: hsl(208.0, 100.0, 57.0),
			black: hsl(0.0, 0.0, 0.0),
			white: hsl(0.0, 0.0, 100.0),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const TOKEN_NAMES: [&str; 48] = [
		"accent",
		"accent-faint",
		"accent-deep",
		"ink",
		"ink-dull",
		"ink-faint",
		"app",
		"app-box",
		"app-dark-box",
		"app-darker-box",
		"app-light-box",
		"app-overlay",
		"app-input",
		"app-focus",
		"app-line",
		"app-divider",
		"app-button",
		"app-selected",
		"app-selected-item",
		"app-hover",
		"app-active",
		"app-shade",
		"app-frame",
		"app-slider",
		"app-explorer-scrollbar",
		"sidebar",
		"sidebar-box",
		"sidebar-line",
		"sidebar-ink",
		"sidebar-ink-dull",
		"sidebar-ink-faint",
		"sidebar-divider",
		"sidebar-button",
		"sidebar-selected",
		"sidebar-shade",
		"menu",
		"menu-line",
		"menu-ink",
		"menu-faint",
		"menu-hover",
		"menu-selected",
		"menu-shade",
		"status-success",
		"status-warning",
		"status-error",
		"status-info",
		"black",
		"white",
	];

	#[test]
	fn every_theme_defines_every_token() {
		for name in ThemeName::ALL {
			let entries = name.tokens().entries();
			let names: Vec<&str> = entries.iter().map(|(n, _)| *n).collect();
			assert_eq!(names, TOKEN_NAMES, "{name:?} token set");
			for (token, color) in entries {
				assert!(
					[color.h, color.s, color.l, color.a]
						.iter()
						.all(|c| (0.0..=1.0).contains(c)),
					"{name:?} {token} out of range: {color:?}"
				);
			}
		}
	}

	#[test]
	fn themes_are_distinct() {
		for (i, a) in ThemeName::ALL.iter().enumerate() {
			for b in &ThemeName::ALL[i + 1..] {
				assert_ne!(a.tokens(), b.tokens(), "{a:?} and {b:?} are identical");
			}
		}
	}

	#[test]
	fn values_match_the_tokens_package() {
		let dark = Tokens::dark();
		assert_eq!(dark.accent, hsl(208.0, 100.0, 57.0));
		assert_eq!(dark.app, hsl(235.0, 15.0, 13.0));
		let light = Tokens::light();
		assert_eq!(light.app, hsl(235.0, 5.0, 100.0));
		assert_eq!(light.ink, hsl(235.0, 5.0, 25.0));
		assert_eq!(light.status_error, dark.status_error);
	}
}
