//! The file-op dialogs, React's `DeleteModal` and the conflict part of
//! `FileOperationModal` (`components/modals/*.tsx@723724b`), on the shared
//! [`Dialog`].
//!
//! - Trash: a confirmation for anything holding a folder, `Trash 'name'`.
//! - Permanent delete: a danger dialog that names the item count and opens
//!   with focus on Cancel; its CTA takes a click, or a move to it with Tab or
//!   the arrows first.
//! - Paste with name collisions: Skip (default), Keep both or Replace.

use gpui::prelude::*;
use gpui::{div, px, App, Context, Entity, Window};

use sd_native_theme::{ActiveTheme as _, Icon};
use sd_native_ui::Dialog;

use super::{delete_title, items_label, quoted_names, ConflictChoice};

/// How many clashing names the conflict dialog lists before it counts.
const CLASHES_SHOWN: usize = 5;

/// The trash confirmation, asked when a folder is among `names`.
pub fn trash_dialog(names: &[&str]) -> Dialog {
	Dialog::new(delete_title(names, false))
		.icon(Icon::WarningCircle)
		.description(format!(
			"Moves {} to the Trash, with everything inside.",
			items_label(names)
		))
		.close_label("Cancel")
		.cta("Move to Trash")
		.width(px(520.0))
}

/// The permanent delete dialog. A danger CTA: the host focuses Cancel and
/// Enter does not confirm it.
pub fn permanent_delete_dialog(names: &[&str]) -> Dialog {
	let count = names.len();
	let what = if count == 1 {
		"1 item".to_string()
	} else {
		format!("{count} items")
	};
	Dialog::new(delete_title(names, true))
		.icon(Icon::WarningCircle)
		.description(format!(
			"Deletes {what} permanently. They do not go to the Trash and cannot be recovered."
		))
		.close_label("Cancel")
		.cta(format!("Delete {what}"))
		.danger()
		.ignore_click_outside()
		.width(px(520.0))
}

/// The conflict dialog over `body`.
pub fn conflict_dialog(
	move_files: bool,
	collisions: &[String],
	body: Entity<ConflictBody>,
) -> Dialog {
	let description = match collisions {
		[one] => format!("An item named '{one}' is already in this folder."),
		many => format!(
			"{} items are already in this folder: {}.",
			many.len(),
			quoted_names(many, CLASHES_SHOWN)
		),
	};
	Dialog::new(if move_files { "Move" } else { "Copy" })
		.icon(Icon::WarningCircle)
		.description(description)
		.body(body)
		.close_label("Cancel")
		.cta(if move_files { "Move" } else { "Paste" })
		.width(px(480.0))
}

/// The \"If files already exist\" choice list.
pub struct ConflictBody {
	choice: ConflictChoice,
}

impl ConflictBody {
	pub fn new(_cx: &mut Context<Self>) -> Self {
		ConflictBody {
			choice: ConflictChoice::default(),
		}
	}

	pub fn choice(&self) -> ConflictChoice {
		self.choice
	}

	pub fn set_choice(&mut self, choice: ConflictChoice, cx: &mut Context<Self>) {
		self.choice = choice;
		cx.notify();
	}
}

impl Render for ConflictBody {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.flex()
			.flex_col()
			.gap(px(2.0))
			.child(
				div()
					.mb(px(4.0))
					.text_size(theme.text_sm)
					.child("If files already exist:"),
			)
			.children(
				ConflictChoice::ALL
					.into_iter()
					.enumerate()
					.map(|(index, choice)| {
						let chosen = self.choice == choice;
						div()
							.id(("conflict-choice", index))
							.debug_selector(|| format!("conflict-{choice:?}"))
							.flex()
							.items_center()
							.gap(px(8.0))
							.px(px(8.0))
							.py(px(8.0))
							.rounded(px(6.0))
							.cursor_pointer()
							.text_size(theme.text_sm)
							.when(chosen, |row| row.bg(theme.accent.opacity(0.15)))
							.hover(|row| row.bg(theme.app_hover))
							.on_click(
								cx.listener(move |body, _, _, cx| body.set_choice(choice, cx)),
							)
							.child(
								div()
									.size(px(12.0))
									.rounded_full()
									.border_1()
									.border_color(if chosen {
										theme.accent
									} else {
										theme.ink_faint
									})
									.when(chosen, |dot| dot.bg(theme.accent)),
							)
							.child(choice.label())
					}),
			)
	}
}

/// A conflict body, for tests and the pane.
pub fn conflict_body(cx: &mut App) -> Entity<ConflictBody> {
	cx.new(ConflictBody::new)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_permanent_dialog_names_the_count() {
		// Dialog's fields are private; the strings it is built from are not.
		assert_eq!(delete_title(&["a", "b", "c"], true), "Delete 3 items");
		let _ = permanent_delete_dialog(&["a", "b", "c"]);
		let _ = trash_dialog(&["Docs"]);
	}
}
