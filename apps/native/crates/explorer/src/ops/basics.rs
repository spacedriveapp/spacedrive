//! File-manager basics on top of the pane's flows: New Folder, Get Info's
//! panel, and the commands that reach the pane from outside its own element,
//! the menu bar among them.

use std::time::Duration;

use gpui::{App, Context, Global, WeakEntity, Window};

use sd_native_model::adapters::dir::{on_daemon, DaemonRuntime};
use sd_native_model::RowSource as _;
use sd_native_services::wire::{CreateFolderInput, SdPath};
use sd_native_services::CommandError;

use super::flows::RELOAD_AFTER;
use crate::actions::OpenParent;
use crate::context_menu::MenuCommand;
use crate::geometry::ViewGeometry as _;
use crate::pane::ExplorerPane;

gpui::actions!(explorer, [NewFolder]);

/// The inspector's toggle, which Command-I runs. Named, not imported: one
/// feature crate never depends on another.
const TOGGLE_INSPECTOR: &str = "native_inspector::ToggleInspector";

/// The name a new folder gets (`useEmptySpaceContextMenu.ts@723724b`).
const UNTITLED: &str = "Untitled Folder";

/// Every pane, so a menu bar command finds the focused one.
#[derive(Default)]
struct Panes(Vec<WeakEntity<ExplorerPane>>);

impl Global for Panes {}

/// Handle the commands no element of the pane takes. The pane's
/// `bind_keys` calls it once, before the first pane is built.
pub(super) fn register(cx: &mut App) {
	cx.observe_new(|_: &mut ExplorerPane, _, cx| {
		let pane = cx.entity().downgrade();
		cx.default_global::<Panes>().0.push(pane);
	})
	.detach();
	cx.on_action(|_: &NewFolder, cx| {
		on_focused_pane(cx, |pane, window, cx| {
			pane.run_command(MenuCommand::NewFolder, window, cx)
		})
	});
	cx.on_action(|_: &OpenParent, cx| {
		on_focused_pane(cx, |pane, _, cx| {
			if !pane.is_busy(cx) {
				pane.session.update(cx, |session, cx| session.go_up(cx));
			}
		})
	});
}

/// Run `run` on the pane that has the active window's focus, or on the only
/// pane there is.
fn on_focused_pane(
	cx: &mut App,
	run: impl FnOnce(&mut ExplorerPane, &mut Window, &mut Context<ExplorerPane>) + 'static,
) {
	// The window is still borrowed while its action is being dispatched.
	cx.defer(move |cx| {
		let Some(window) = cx.active_window() else {
			return;
		};
		let _ = window.update(cx, |_, window, cx| {
			let panes: Vec<_> = {
				let registry = cx.default_global::<Panes>();
				registry.0.retain(|pane| pane.upgrade().is_some());
				registry.0.iter().filter_map(WeakEntity::upgrade).collect()
			};
			let focused = panes
				.iter()
				.find(|pane| pane.read(cx).focus.contains_focused(window, cx));
			let only = (panes.len() == 1).then(|| &panes[0]);
			if let Some(pane) = focused.or(only) {
				pane.update(cx, |pane, cx| run(pane, window, cx));
			}
		});
	});
}

/// Show or hide the inspector, as Command-I does.
pub(super) fn toggle_inspector(window: &mut Window, cx: &mut App) {
	// Only a build without the inspector lacks the action.
	if let Ok(action) = cx.build_action(TOGGLE_INSPECTOR, None) {
		window.dispatch_action(action, cx);
	}
}

/// `Untitled Folder`, or the first `Untitled Folder N` from 2 that is free.
/// Names differing only in case count as taken, as they do on macOS.
pub fn free_folder_name<'a>(taken: impl IntoIterator<Item = &'a str>) -> String {
	let taken: Vec<String> = taken.into_iter().map(str::to_lowercase).collect();
	let free = |name: &String| !taken.contains(&name.to_lowercase());
	std::iter::once(UNTITLED.to_owned())
		.chain((2..).map(|n| format!("{UNTITLED} {n}")))
		.find(free)
		.unwrap_or_else(|| UNTITLED.to_owned())
}

impl ExplorerPane {
	/// Make a folder in the folder shown, then rename it in place.
	pub(crate) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.is_busy(cx) {
			return;
		}
		// Read the folder now, so the name is free of what is really there.
		self.reload(window, cx);
		let Some(parent) = self.current_folder() else {
			return;
		};
		let Some(target) = self.target(window, cx) else {
			return;
		};
		let name = free_folder_name(self.rows.iter().map(|row| row.name.as_ref()));
		let input = CreateFolderInput {
			parent: parent.clone(),
			name: name.clone(),
			items: Vec::new(),
		};
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		cx.spawn_in(window, async move |this, cx| {
			let client = target.client.clone();
			let sent = on_daemon(runtime, async move {
				client
					.create_folder(target.library, input)
					.await
					.map_err(CommandError::from)
			})
			.await
			.unwrap_or_else(|| Err(CommandError::dropped()));
			match sent {
				Ok(_) => {
					// The listing may take a moment to have the folder.
					for wait in std::iter::once(Duration::ZERO).chain(RELOAD_AFTER) {
						cx.background_executor().timer(wait).await;
						let done = this.update_in(cx, |pane, window, cx| {
							pane.rename_new_folder(&parent, &name, window, cx)
						});
						if done.unwrap_or(true) {
							break;
						}
					}
				}
				Err(CommandError::Refused(why)) => {
					let _ = this.update_in(cx, |pane, window, cx| {
						pane.refused(format!("Could not create '{name}'"), why, window, cx)
					});
				}
				Err(CommandError::Unconfirmed(why)) => {
					let _ = this.update_in(cx, |pane, window, cx| {
						pane.unconfirmed(&format!("creation of '{name}'"), &why, window, cx)
					});
				}
			}
		})
		.detach();
	}

	/// Select the new folder `name` and open its rename field. False while
	/// the listing does not have it yet; true also when the user has gone
	/// on to something else.
	fn rename_new_folder(
		&mut self,
		parent: &SdPath,
		name: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> bool {
		if self.current_folder().as_ref() != Some(parent) || self.is_busy(cx) {
			return true;
		}
		self.reload(window, cx);
		let Some(id) = self
			.rows
			.iter()
			.find(|row| row.is_dir && row.name.as_ref() == name)
			.map(|row| row.id)
		else {
			return false;
		};
		self.selection.update(cx, |selection, cx| {
			selection.select_only(id);
			cx.notify();
		});
		if let Some(index) = self.source.read(cx).locate(id) {
			self.list.read(cx).geometry(cx).scroll_to(index);
			self.grid.read(cx).scroll_to(index);
		}
		self.start_rename(window, cx);
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_taken_name_counts_up() {
		assert_eq!(free_folder_name([]), "Untitled Folder");
		assert_eq!(free_folder_name(["a.txt"]), "Untitled Folder");
		assert_eq!(free_folder_name(["untitled folder"]), "Untitled Folder 2");
		assert_eq!(
			free_folder_name(["Untitled Folder", "Untitled Folder 2"]),
			"Untitled Folder 3"
		);
	}
}
