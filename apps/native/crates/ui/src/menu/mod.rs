//! # Menus
//!
//! One menu model, [`MenuDef`], with no gpui in it (R-MENU-1), and the drawn
//! renderer for it (R-MENU-2): [`open_menu`] for a menu at a point or under
//! a trigger, [`open_context_menu`] and [`ContextMenu`] for right-click.
//! A native NSMenu renderer (PLT-7) reads the same [`MenuDef`].

mod context;
mod def;
mod nav;
mod view;

pub use context::{clamp_to_window, open_context_menu, ContextMenu};
pub use def::{MenuAction, MenuDef, MenuItem, Submenu};
pub use nav::{MenuKey, MenuNav, MenuOutcome, TYPEAHEAD_RESET};
pub(crate) use view::menu_panel;
pub use view::{open_menu, MenuAnchor, MenuView, OnSelect, MIN_WIDTH};
