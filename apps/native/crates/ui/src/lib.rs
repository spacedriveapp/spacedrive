//! # sd-native-ui
//!
//! The native client's UI kit: SpaceUI-shaped components over gpui, named
//! after their `@spacedrive/primitives` counterparts, whose web rendering is
//! the spec. Components depend on gpui and the theme only, never on the app,
//! the daemon or a surface, so a surface composes them and a new component
//! touches this crate and the [`gallery`] alone.

#[cfg(all(feature = "preview", not(debug_assertions)))]
compile_error!("the preview feature is dev only; a release build never enables it");

mod button;
pub mod clock;
pub mod dialog;
pub mod gallery;
mod glyph;
pub mod input;
pub mod layer;
pub mod menu;
mod notice;
mod popover;
#[cfg(feature = "preview")]
pub mod scene;
pub mod toast;

pub use button::{Button, ButtonRounding, ButtonSize, ButtonVariant};
pub use dialog::{Dialog, DialogHost, DialogId, DialogResult};
pub use glyph::Glyph;
pub use input::{InputSize, InputVariant, TextInput, TextInputEvent};
pub use notice::{Notice, NoticeTone};
pub use popover::{open_popover, Popover, PopoverPanel};
pub use toast::{Toast, ToastCard, ToastHost, ToastId, ToastKind};
