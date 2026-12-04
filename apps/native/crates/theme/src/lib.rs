//! # sd-native-theme
//!
//! The native client's design tokens, theme and bundled assets. It depends on
//! gpui alone, so any crate can paint in the app's colors without pulling in
//! components or the daemon. No color literal belongs outside this crate.

pub mod assets;
pub mod icons;
pub mod theme;
pub mod tokens;

pub use assets::Assets;
pub use icons::Icon;
pub use theme::{ActiveTheme, Theme};
pub use tokens::{ThemeName, Tokens};
