//! # Gallery window
//!
//! `spacedrive-native --gallery`: the UI kit's gallery in a live window, with
//! no daemon and no gpui-component. Keys `1` to `7` pick a theme in
//! [`ThemeName::ALL`] order and the secondary key with `T` (⌘T on macOS)
//! cycles through them.

use gpui::{
	div, px, size, App, AppContext as _, Bounds, Context, Entity, FocusHandle,
	InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
	Window, WindowBounds, WindowOptions,
};

use sd_native::actions::{self, CloseWindow, Quit};
use sd_native::appearance;
use sd_native_theme::{Theme, ThemeName};
use sd_native_ui::gallery::Gallery;

/// What the binary was asked to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	/// The app over the daemon, as with no arguments.
	App,
	/// The UI kit gallery, with no daemon.
	Gallery,
}

impl Mode {
	/// The mode for the arguments after the program name. Arguments other
	/// than `--gallery` are ignored, as they were before it existed.
	pub fn from_args(args: impl IntoIterator<Item = String>) -> Self {
		if args.into_iter().any(|arg| arg == "--gallery") {
			Mode::Gallery
		} else {
			Mode::App
		}
	}
}

/// The theme a digit key picks: `1` is the first of [`ThemeName::ALL`].
pub fn theme_for_key(key: &str) -> Option<ThemeName> {
	let digit: usize = key.parse().ok()?;
	ThemeName::ALL.get(digit.checked_sub(1)?).copied()
}

/// The theme after `theme` in [`ThemeName::ALL`], wrapping to the first.
pub fn next_theme(theme: ThemeName) -> ThemeName {
	let index = ThemeName::ALL
		.iter()
		.position(|name| *name == theme)
		.unwrap_or(0);
	ThemeName::ALL[(index + 1) % ThemeName::ALL.len()]
}

fn title(theme: ThemeName) -> String {
	format!("Spacedrive Gallery — {theme:?}")
}

/// The window's root: the gallery, and the keys that switch its theme.
struct GalleryWindow {
	gallery: Entity<Gallery>,
	focus: FocusHandle,
	theme: ThemeName,
}

impl GalleryWindow {
	fn set_theme(&mut self, theme: ThemeName, window: &mut Window, cx: &mut Context<Self>) {
		self.theme = theme;
		cx.set_global(Theme::from_tokens(theme));
		window.set_window_title(&title(theme));
		cx.refresh_windows();
	}

	fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
		let keystroke = &event.keystroke;
		let modifiers = keystroke.modifiers;
		let picked = if modifiers.secondary()
			&& modifiers.number_of_modifiers() == 1
			&& keystroke.key.eq_ignore_ascii_case("t")
		{
			Some(next_theme(self.theme))
		} else if !modifiers.modified() {
			theme_for_key(&keystroke.key)
		} else {
			None
		};
		if let Some(theme) = picked {
			self.set_theme(theme, window, cx);
			cx.stop_propagation();
		}
	}
}

impl Render for GalleryWindow {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		div()
			.track_focus(&self.focus)
			.size_full()
			.on_key_down(cx.listener(Self::on_key_down))
			.child(self.gallery.clone())
	}
}

/// Open the gallery window. Run inside `Application::run`.
pub fn open(cx: &mut App) {
	let theme = appearance::theme_for(cx.window_appearance());
	cx.set_global(Theme::from_tokens(theme));
	cx.bind_keys(actions::key_bindings());
	cx.on_action(|_: &Quit, cx| cx.quit());
	cx.on_action(|_: &CloseWindow, cx| {
		if let Some(window) = cx.active_window() {
			let _ = window.update(cx, |_, window, _| window.remove_window());
		}
	});
	cx.on_window_closed(|cx, _| {
		if cx.windows().is_empty() {
			cx.quit();
		}
	})
	.detach();

	let bounds = Bounds::centered(None, size(px(1024.0), px(760.0)), cx);
	let options = WindowOptions {
		window_bounds: Some(WindowBounds::Windowed(bounds)),
		titlebar: Some(gpui::TitlebarOptions {
			title: Some(title(theme).into()),
			..Default::default()
		}),
		..Default::default()
	};
	let opened = cx.open_window(options, |window, cx| {
		let view = cx.new(|cx| GalleryWindow {
			gallery: cx.new(|_| Gallery),
			focus: cx.focus_handle(),
			theme,
		});
		let focus = view.read(cx).focus.clone();
		window.focus(&focus, cx);
		view
	});
	if let Err(error) = opened {
		tracing::error!(%error, "could not open the gallery window");
		cx.quit();
		return;
	}
	cx.activate(true);
}

#[cfg(test)]
mod tests {
	use super::*;

	fn args(list: &[&str]) -> Vec<String> {
		list.iter().map(|arg| arg.to_string()).collect()
	}

	#[test]
	fn gallery_flag_selects_the_gallery() {
		assert_eq!(Mode::from_args(args(&["--gallery"])), Mode::Gallery);
		assert_eq!(Mode::from_args(args(&["-x", "--gallery"])), Mode::Gallery);
	}

	#[test]
	fn no_arguments_keep_the_app() {
		assert_eq!(Mode::from_args(args(&[])), Mode::App);
		assert_eq!(Mode::from_args(args(&["--other"])), Mode::App);
	}

	#[test]
	fn every_theme_builds() {
		for name in ThemeName::ALL {
			let theme = Theme::from_tokens(name);
			assert_eq!(theme.app, name.tokens().app, "{name:?}");
		}
	}

	#[test]
	fn digits_pick_each_theme_in_order() {
		for (index, name) in ThemeName::ALL.iter().enumerate() {
			assert_eq!(theme_for_key(&(index + 1).to_string()), Some(*name));
		}
		assert_eq!(theme_for_key("0"), None);
		assert_eq!(theme_for_key("8"), None);
		assert_eq!(theme_for_key("a"), None);
	}

	#[test]
	fn cycling_visits_every_theme_and_wraps() {
		let mut theme = ThemeName::ALL[0];
		for expected in ThemeName::ALL
			.iter()
			.cycle()
			.skip(1)
			.take(ThemeName::ALL.len())
		{
			theme = next_theme(theme);
			assert_eq!(theme, *expected);
		}
		assert_eq!(theme, ThemeName::ALL[0]);
	}
}
