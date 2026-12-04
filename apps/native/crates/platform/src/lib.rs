//! # sd-native-platform
//!
//! What the native client needs from the operating system that gpui does not
//! give it. Every function has the same signature on every platform; the
//! platforms that lack a feature return [`Unsupported`] or a neutral value, so
//! call sites never grow `cfg` blocks.
//!
//! One rule for the AppKit code that lands here: mutating an `NSWindow` from
//! inside a gpui window update re-enters gpui and panics with "RefCell already
//! borrowed". Keep a retained handle to the native window and change it from
//! a spawned task.

use gpui::{Pixels, Point, SharedString, TitlebarOptions};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as imp;

#[cfg(not(target_os = "macos"))]
mod other;
#[cfg(not(target_os = "macos"))]
use other as imp;

/// A platform feature this build does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported;

impl std::fmt::Display for Unsupported {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("not supported on this platform")
	}
}

impl std::error::Error for Unsupported {}

/// How the window's title bar is drawn, and the room the app's own title bar
/// leaves for the system's controls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
	/// Whether the app draws the title bar under transparent system chrome.
	pub transparent_titlebar: bool,
	/// Where the system puts the window buttons, when the app draws the bar.
	pub traffic_lights: Option<Point<Pixels>>,
	/// Height of the app's title bar.
	pub titlebar_height: Pixels,
	/// Space before the title bar's first item, clear of the window buttons.
	pub leading_inset: Pixels,
}

/// The chrome for this platform.
pub fn chrome() -> Chrome {
	imp::chrome()
}

/// gpui title bar options matching [`chrome`].
pub fn titlebar(title: impl Into<SharedString>) -> TitlebarOptions {
	let chrome = chrome();
	TitlebarOptions {
		title: Some(title.into()),
		appears_transparent: chrome.transparent_titlebar,
		traffic_light_position: chrome.traffic_lights,
	}
}
