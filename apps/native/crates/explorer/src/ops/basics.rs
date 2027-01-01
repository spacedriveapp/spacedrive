//! File-manager basics on top of the pane's flows: New Folder, Get Info's
//! panel, and the commands that reach the pane from outside its own element,
//! the menu bar among them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
	App, AsyncWindowContext, Context, Entity, EntityId, Global, KeyBinding, Task, WeakEntity,
	Window,
};
use tokio::sync::broadcast::error::RecvError;

use sd_native_model::adapters::dir::{on_daemon, DaemonRuntime, DirSource};
use sd_native_model::{RowId, RowSource as _, Selection, WindowCx};
use sd_native_services::wire::{
	CreateFolderInput, DirectoryListingInput, Event, SdPath, TrackSourceInput,
};
use sd_native_services::{CommandError, FileOpsClient};
use sd_native_ui::{Toast, ToastId};

use crate::actions::OpenParent;
use crate::context_menu::MenuCommand;
use crate::geometry::ViewGeometry as _;
use crate::pane::ExplorerPane;
use crate::KEY_CONTEXT;

gpui::actions!(explorer, [NewFolder, RevealSelected]);

/// Command-Shift-R, React's `explorer.revealInNativeExplorer`.
const REVEAL_KEYS: &str = "secondary-shift-r";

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
	cx.bind_keys([KeyBinding::new(
		REVEAL_KEYS,
		RevealSelected,
		Some(KEY_CONTEXT),
	)]);
	cx.on_action(|_: &RevealSelected, cx| {
		on_focused_pane(cx, |pane, window, cx| {
			// One item, as the menu row has it.
			if pane.selected_rows(cx).len() == 1 {
				pane.run_command(MenuCommand::Reveal, window, cx)
			}
		})
	});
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

/// `Untitled Folder`, then `Untitled Folder 2` and on, less the `taken`
/// ones. Names differing only in case count as taken, as they do on macOS.
fn free_folder_names<'a>(taken: impl IntoIterator<Item = &'a str>) -> Vec<String> {
	let taken: HashSet<String> = taken.into_iter().map(str::to_lowercase).collect();
	std::iter::once(UNTITLED.to_owned())
		.chain((2..).map(|n| format!("{UNTITLED} {n}")))
		.filter(|name| !taken.contains(&name.to_lowercase()))
		.take(NAMES_TRIED)
		.collect()
}

impl ExplorerPane {
	/// Make a folder in the folder shown, then rename it in place.
	///
	/// Only some rows may be loaded, so they do not prove a name is free.
	/// The daemon does: `files.createFolder` refuses a name that is there,
	/// and the next one is tried.
	pub(crate) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.cannot_change(cx) {
			return;
		}
		let (Some(parent), Some(place), Some(source)) = (
			self.current_folder(cx),
			self.place.clone(),
			self.source.clone(),
		) else {
			return;
		};
		let Some(target) = self.target(window, cx) else {
			return;
		};
		let names = {
			let source = source.read(cx);
			let loaded =
				(0..source.len()).filter_map(|index| Some(source.row(index)?.name.as_ref()));
			free_folder_names(loaded)
		};
		let asked = Asked {
			place,
			source,
			selection: self.selection.read(cx).clone(),
		};
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		cx.spawn_in(window, async move |this, cx| {
			let client = target.client.clone();
			let library = target.library;
			let folder = parent.clone();
			let (name, sent) = on_daemon(runtime.clone(), async move {
				create_first_free(client, library, folder, names).await
			})
			.await
			.unwrap_or_else(|| (UNTITLED.to_owned(), Err(CommandError::dropped())));
			match sent {
				Ok(()) => rename_once_listed(this, parent, name, asked, runtime, cx).await,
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

	/// Add the selected folder to Locations through `sources.track`, which
	/// indexes it and changes nothing in it.
	pub(crate) fn add_to_locations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let rows = self.selected_rows(cx);
		let [row] = rows.as_slice() else { return };
		let Some(path) = self.local_path(row).filter(|_| row.is_dir) else {
			return;
		};
		let Some(window_cx) = WindowCx::get(window, cx) else {
			return;
		};
		let Some(library) = window_cx.library_id else {
			return;
		};
		let client = window_cx.clients.sidebar.clone();
		let events = window_cx.events.clone();
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		let name = row.name.to_string();
		cx.spawn_in(window, async move |this, cx| {
			let call = async move {
				client
					.track_source(library, TrackSourceInput::in_library(path))
					.await
					.map_err(CommandError::from)
			};
			let sent = on_daemon(runtime, call)
				.await
				.unwrap_or_else(|| Err(CommandError::dropped()));
			// Core announces no change to its sources, so tell this window's
			// sidebar to read them again. A refused or lost request may
			// still have registered the folder.
			let _ = events.send(Event::ResourceChanged {
				resource_type: "source".into(),
				resource: Default::default(),
				metadata: None,
			});
			let _ = this.update_in(cx, |pane, window, cx| match sent {
				Ok(_) => {
					let title = format!("Added '{name}' to Locations");
					pane.toast(Toast::info(title), cx);
				}
				Err(CommandError::Refused(why)) => {
					let title = format!("Could not add '{name}' to Locations");
					pane.refused(title, why, window, cx)
				}
				Err(CommandError::Unconfirmed(why)) => {
					let what = format!("adding '{name}' to Locations");
					pane.unconfirmed(&what, &why, window, cx)
				}
			});
		})
		.detach();
	}

	/// One look for the new folder `name`: select it and open its rename
	/// field once it is loaded, unless the user has gone on to something
	/// else.
	fn look_for(
		&mut self,
		name: &str,
		asked: &Asked,
		tick: u32,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Look {
		if self.source.as_ref() != Some(&asked.source)
			|| self.place.as_ref() != Some(&asked.place)
			|| self.is_busy(cx)
			|| *self.selection.read(cx) != asked.selection
		{
			return Look::Done;
		}
		let source = asked.source.read(cx);
		let found = (0..source.len()).find_map(|index| {
			let row = source.row(index)?;
			(row.is_dir && row.name.as_ref() == name).then_some((index, row.id))
		});
		if let Some((index, id)) = found {
			self.selection.update(cx, |selection, cx| {
				selection.select_only(id);
				cx.notify();
			});
			self.scroll_to(index, cx);
			self.start_rename(window, cx);
			return Look::Done;
		}
		let listing = source.listing();
		let loading = listing.is_loading();
		// A page the view has not shown is not held: ask where the row is.
		if !loading && !listing.store().is_complete() && ELSEWHERE_TICKS.contains(&tick) {
			let shape = listing.shape();
			return Look::Elsewhere(DirectoryListingInput {
				path: shape.path.clone(),
				limit: None,
				include_hidden: Some(shape.include_hidden),
				sort_by: shape.sort,
				folders_first: Some(shape.folders_first),
				overlay: None,
				offset: None,
				after: None,
			});
		}
		if !loading && RELOAD_TICKS.contains(&tick) {
			self.reload(cx);
		}
		Look::Wait
	}

	fn scroll_to(&self, index: usize, cx: &App) {
		if let Some(views) = &self.views {
			views.list.read(cx).geometry(cx).scroll_to(index);
			views.grid.read(cx).scroll_to(index);
		}
	}
}

/// Each pane's watch on the daemon's job events.
#[derive(Default)]
struct JobWatches(HashMap<EntityId, Task<()>>);

impl Global for JobWatches {}

impl ExplorerPane {
	/// Say how file jobs start and end, from now on. Job events name no
	/// library and no request, so every file job the daemon runs is told.
	pub(super) fn watch_jobs(&mut self, window: &Window, cx: &mut Context<Self>) {
		let id = cx.entity_id();
		if cx.default_global::<JobWatches>().0.contains_key(&id) {
			return;
		}
		let Some(window_cx) = WindowCx::get(window, cx) else {
			return;
		};
		let mut events = window_cx.subscribe();
		let watch = cx.spawn(async move |this, cx| {
			// The toast of each job still running.
			let mut running = HashMap::new();
			loop {
				let event = match events.recv().await {
					Ok(event) => event,
					// The end of a job may be among what was lost.
					Err(RecvError::Lagged(_)) => Event::Refresh,
					Err(RecvError::Closed) => break,
				};
				let told = this.update(cx, |pane, cx| pane.job_event(event, &mut running, cx));
				if told.is_err() {
					break;
				}
			}
		});
		cx.default_global::<JobWatches>().0.insert(id, watch);
		cx.on_release(move |_, cx| {
			cx.default_global::<JobWatches>().0.remove(&id);
		})
		.detach();
	}

	fn job_event(
		&mut self,
		event: Event,
		running: &mut HashMap<String, ToastId>,
		cx: &mut Context<Self>,
	) {
		let (job_id, job_type, end) = match event {
			Event::JobStarted { job_id, job_type } => (job_id, job_type, None),
			Event::JobCompleted { job_id, job_type } => (job_id, job_type, Some(End::Finished)),
			Event::JobFailed {
				job_id,
				job_type,
				error,
			} => (job_id, job_type, Some(End::Failed(error))),
			Event::JobCancelled { job_id, job_type } => (job_id, job_type, Some(End::Canceled)),
			// The daemon was away: how a running job ended is not known.
			Event::Refresh => {
				for (_, toast) in running.drain() {
					self.toasts.update(cx, |host, cx| host.dismiss(toast, cx));
				}
				return;
			}
			_ => return,
		};
		let Some(toast) = job_toast(&job_type, end.as_ref()) else {
			return;
		};
		#[cfg(test)]
		self.toast_log.borrow_mut().push(toast.clone());
		let shown = running.remove(&job_id);
		let shown = self.toasts.update(cx, |host, cx| match shown {
			Some(id) if host.update(id, toast.clone(), cx) => id,
			_ => host.show(toast, cx),
		});
		if end.is_none() {
			running.insert(job_id, shown);
		} else {
			self.reload(cx);
		}
	}
}

enum End {
	Finished,
	Failed(String),
	Canceled,
}

/// The toast for a file job that started (`end` is none) or ended; none for
/// other jobs. A finished job may still have skipped or failed some items, so
/// no title says more than that it finished.
fn job_toast(job_type: &str, end: Option<&End>) -> Option<Toast> {
	// A move made with `files.copy` runs as a `file_copy` job.
	let (running, noun) = match job_type {
		"file_copy" => ("Copying or moving files", "Copy or move"),
		"move_files" => ("Moving files", "Move"),
		"delete_files" => ("Removing files", "Removal"),
		"rename_files" => ("Renaming", "Rename"),
		_ => return None,
	};
	const CHECK: &str = "Skipped or failed items are not reported. Check the folder.";
	Some(match end {
		None => Toast::info(format!("{running}\u{2026}")).sticky(),
		Some(End::Finished) if job_type == "rename_files" => {
			Toast::info(format!("{noun} finished"))
		}
		Some(End::Finished) => Toast::info(format!("{noun} finished")).body(CHECK),
		Some(End::Failed(why)) => Toast::error(format!("{noun} failed"))
			.body(format!("{why}. Some items may have changed.")),
		Some(End::Canceled) => {
			Toast::info(format!("{noun} canceled")).body("Some items may have changed.")
		}
	})
}

/// Where the user was when they asked for a new folder.
struct Asked {
	place: SdPath,
	source: Entity<DirSource>,
	selection: Selection,
}

enum Look {
	/// Renaming it, or no longer wanted.
	Done,
	Wait,
	/// It is in no loaded page; this listing says which row it is.
	Elsewhere(DirectoryListingInput),
}

/// How often the listing is looked at for the new folder, and for how long:
/// ten seconds.
const LOOK_EVERY: Duration = Duration::from_millis(100);
const LOOKS: u32 = 100;
/// The looks that ask for the folder again: at once, then 0.4, 1.6 and 4
/// seconds on. A daemon that watches the folder sends the row by itself.
const RELOAD_TICKS: [u32; 4] = [0, 4, 16, 40];
/// The looks that search beyond the loaded pages.
const ELSEWHERE_TICKS: [u32; 3] = [8, 24, 60];

/// Wait for `name` to arrive in the listing of `parent`, then rename it.
async fn rename_once_listed(
	this: WeakEntity<ExplorerPane>,
	parent: SdPath,
	name: String,
	asked: Asked,
	runtime: Option<DaemonRuntime>,
	cx: &mut AsyncWindowContext,
) {
	for tick in 0..LOOKS {
		let Ok(look) = this.update_in(cx, |pane, window, cx| {
			pane.look_for(&name, &asked, tick, window, cx)
		}) else {
			return;
		};
		match look {
			Look::Done => return,
			Look::Wait => {}
			Look::Elsewhere(input) => {
				let Ok(Some((explorer, library))) = cx.update(|window, cx| {
					let window_cx = WindowCx::get(window, cx)?;
					Some((window_cx.clients.explorer.clone(), window_cx.library_id?))
				}) else {
					return;
				};
				let call = async move { explorer.directory_listing(library, input).await };
				let listing = on_daemon(runtime.clone(), call).await;
				let index = listing.and_then(Result::ok).and_then(|listing| {
					let wanted = parent.clone();
					listing.files.iter().position(|file| {
						file.name == name
							&& matches!((&file.sd_path, &wanted),
							(SdPath::Physical { path, .. }, SdPath::Physical { path: parent, .. })
								if path.parent() == Some(parent.as_path()))
					})
				});
				// Scrolling there has the view ask for that page.
				if let Some(index) = index {
					let _ = this.update(cx, |pane, cx| {
						pane.scroll_to(index, cx);
						cx.notify();
					});
				}
			}
		}
		cx.background_executor().timer(LOOK_EVERY).await;
	}
}

/// How many names are tried before giving up.
const NAMES_TRIED: usize = 100;

/// Create the first of `names` the daemon does not have. Answers the name
/// it ended on and how that went.
async fn create_first_free(
	client: Arc<dyn FileOpsClient>,
	library: RowId,
	parent: SdPath,
	names: Vec<String>,
) -> (String, Result<(), CommandError>) {
	let mut last = (UNTITLED.to_owned(), Ok(()));
	for name in names {
		let input = CreateFolderInput {
			parent: parent.clone(),
			name: name.clone(),
			items: Vec::new(),
		};
		let sent = client
			.create_folder(library, input)
			.await
			.map(|_| ())
			.map_err(CommandError::from);
		let taken = matches!(&sent, Err(CommandError::Refused(why)) if is_name_taken(why));
		last = (name, sent);
		if !taken {
			break;
		}
	}
	last
}

/// Whether core refused a new folder because something has its name. The
/// daemon sends only the message, which carries the OS's error.
fn is_name_taken(why: &str) -> bool {
	let why = why.to_lowercase();
	[
		"file exists",
		"already exists",
		"os error 17)",
		"os error 183)",
	]
	.iter()
	.any(|sign| why.contains(sign))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_count_up_and_skip_those_on_screen() {
		let names = free_folder_names([]);
		assert_eq!(names[..2], ["Untitled Folder", "Untitled Folder 2"]);
		let names = free_folder_names(["untitled folder", "Untitled Folder 3"]);
		assert_eq!(names[..2], ["Untitled Folder 2", "Untitled Folder 4"]);
		assert_eq!(names.len(), NAMES_TRIED);
	}

	#[test]
	fn only_a_clash_tries_another_name() {
		assert!(is_name_taken(
			"Failed to create directory: IO error: File exists (os error 17)"
		));
		assert!(!is_name_taken(
			"Failed to create directory: IO error: Permission denied (os error 13)"
		));
	}
}
