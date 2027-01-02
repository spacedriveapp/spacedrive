//! # Spacedrive Native
//!
//! The gpui client, as a library so the dev-only preview crate can render
//! its views. The binary in `main.rs` opens one window over [`shell::Shell`].
//!
//! Crates, from the bottom up: `sd-native-theme` (tokens, theme, icons),
//! `sd-native-ui` (the UI kit and its gallery), `sd-native-platform`
//! (operating system escapes), `sd-native-services` (the daemon side, with no
//! gpui), and this one, which composes them. Each surface is a folder here
//! that owns its views and its preview scenes; the shared registries
//! ([`actions`], [`settings`], the scene list and the icon list) take one
//! line per entry.

#[cfg(all(feature = "preview", not(debug_assertions)))]
compile_error!("the preview feature is dev only; a release build never enables it");

pub mod actions;
pub mod appearance;
pub mod daemon;
pub mod root;
#[cfg(feature = "preview")]
pub mod scenes;
pub mod settings;
pub mod shell;
pub mod state;
