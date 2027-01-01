//! The pane's file-op flows: what a key, a menu row or the rename field
//! sets off. Each op runs on the daemon runtime. The daemon answers with a
//! receipt once the job is queued, which is not success: a job can still be
//! refused or fail. So the toast says only that the op was requested, and a
//! cut stays on the clipboard. A call the daemon refuses outright is a "Could
//! not" toast with its message. One that gets no answer may have been taken,
//! so its toast says the result is unknown and the folder reloads.
//!
//! The folder reloads twice on a short timer after a job is queued, and again
//! when the daemon says the job ended ([`crate::ops::basics`], which also
//! says how it ended). "Finished" is not "succeeded" there either.
//!
//! Every op here reads the folder's selection, which a search hides, so none
//! runs while the session searches, nor while the pane's rows are not those
//! of the session's folder ([`ExplorerPane::is_busy`]).

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
	App, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, Global, KeyBinding,
	Window,
};

use sd_native_model::adapters::dir::{on_daemon, DaemonRuntime};
use sd_native_model::{ExplorerMode, Row, RowSource as _, WindowCx};
use sd_native_services::wire::{
	DirectoryListingInput, DirectoryListingOutput, DirectorySortBy, SdPath,
};
use sd_native_services::CommandError;
use sd_native_ui::{DialogResult, Toast};

use super::dialogs::{conflict_body, conflict_dialog, permanent_delete_dialog, trash_dialog};
use super::{delete_if_confirmed, delete_input, is_physical, names_label, plan_paste, send_all};
use super::{rename_input, OpTarget, PastePlan, Sent};
use crate::actions::QuickPreview;
use crate::clipboard::{Clip, ClipOp, Clipboard};
use crate::context_menu::{empty_space_menu, file_menu, FileMenuState, MenuCommand};
use crate::list::local;
use crate::pane::ExplorerPane;
use crate::rename::{RenameEvent, RenameField};
use crate::KEY_CONTEXT;

gpui::actions!(explorer, [DeletePermanently, PasteMove]);

/// Delete for good: Shift-Command-Backspace on macOS, Shift-Delete
/// elsewhere.
#[cfg(target_os = "macos")]
const DELETE_KEYS: &str = "cmd-shift-backspace";
#[cfg(not(target_os = "macos"))]
const DELETE_KEYS: &str = "shift-delete";

/// The keys this card adds to the explorer's.
pub fn key_bindings() -> Vec<KeyBinding> {
	vec![
		KeyBinding::new(DELETE_KEYS, DeletePermanently, Some(KEY_CONTEXT)),
		KeyBinding::new("secondary-alt-v", PasteMove, Some(KEY_CONTEXT)),
	]
}

struct KeysBound;

impl Global for KeysBound {}

/// Bind [`key_bindings`] once. The pane calls it when built.
pub fn bind_keys(cx: &mut App) {
	if !cx.has_global::<KeysBound>() {
		cx.set_global(KeysBound);
		cx.bind_keys(key_bindings());
		super::basics::register(cx);
	}
}

/// How long after a job is queued the folder reloads, then reloads again.
pub(super) const RELOAD_AFTER: [Duration; 2] =
	[Duration::from_millis(400), Duration::from_millis(1200)];

fn path_of(row: &Row) -> Option<PathBuf> {
	match &row.sd_path {
		SdPath::Physical { path, .. } => Some(path.clone()),
		_ => None,
	}
}

impl ExplorerPane {
	/// Where `row` of the folder on screen is on this device's disk.
	pub(crate) fn local_path(&self, row: &Row) -> Option<PathBuf> {
		self.folder_is_here().then(|| path_of(row)).flatten()
	}

	/// The selected rows, in display order. None while any selected row is
	/// not loaded, so no action takes a part of the selection for all of it.
	pub(crate) fn selected_rows(&self, cx: &App) -> Vec<Row> {
		let Some(source) = &self.source else {
			return Vec::new();
		};
		let source = source.read(cx);
		let selection = self.selection.read(cx);
		let rows: Vec<Row> = selection
			.selected(source)
			.into_iter()
			.filter_map(|id| source.locate(id).and_then(|index| source.row(index)))
			.cloned()
			.collect();
		if rows.len() == selection.len() {
			rows
		} else {
			Vec::new()
		}
	}

	/// The folder being shown, as the daemon addresses it. It is named as its
	/// rows are, whatever slug the session used: core deletes the source of a
	/// move between volumes only when both ends carry the same slug.
	pub(crate) fn current_folder(&self, cx: &App) -> Option<SdPath> {
		if !self.shows_session_folder(cx) {
			return None;
		}
		let Some(SdPath::Physical { device_slug, path }) = &self.place else {
			return None;
		};
		let listed =
			self.source
				.as_ref()
				.and_then(|source| match &source.read(cx).row(0)?.sd_path {
					SdPath::Physical { device_slug, .. } => Some(device_slug.clone()),
					_ => None,
				});
		let device_slug = listed
			.or_else(|| {
				(device_slug == local::DEVICE)
					.then(|| self.device.clone())
					.flatten()
			})
			.unwrap_or_else(|| device_slug.clone());
		Some(SdPath::Physical {
			device_slug,
			path: path.clone(),
		})
	}

	pub(super) fn toast(&self, toast: Toast, cx: &mut App) {
		#[cfg(test)]
		self.toast_log.borrow_mut().push(toast.clone());
		self.toasts.update(cx, |host, cx| host.show(toast, cx));
	}

	pub(super) fn error(&self, title: impl Into<String>, body: impl Into<String>, cx: &mut App) {
		self.toast(Toast::error(title.into()).body(body.into()), cx);
	}

	/// Where to send a file command. The job it starts is watched from here.
	pub(super) fn target(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<OpTarget> {
		self.watch_jobs(window, cx);
		match OpTarget::of(window, cx) {
			Ok(target) => Some(target),
			Err(why) => {
				self.error("Could not reach the daemon", why, cx);
				None
			}
		}
	}

	/// A job was queued: say what was requested, and reload the folder. The
	/// receipt does not say how the job ends, so `requested` must not either.
	fn job_queued(&mut self, requested: String, window: &mut Window, cx: &mut Context<Self>) {
		self.toast(Toast::info(requested), cx);
		self.reload_soon(window, cx);
	}

	/// The daemon answered a request with an error: say so, and reload the
	/// folder, since it may have queued the job all the same
	/// ([`CommandError::Refused`]).
	pub(super) fn refused(
		&mut self,
		title: impl Into<String>,
		why: String,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		self.error(title, why, cx);
		self.reload_soon(window, cx);
	}

	/// No answer came for `what`, which the daemon may have queued: say so,
	/// and reload the folder to show whatever happened.
	pub(super) fn unconfirmed(
		&mut self,
		what: &str,
		why: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		self.error(
			format!("Result unknown: {what}"),
			format!("The daemon may have taken the request ({why})."),
			cx,
		);
		self.reload_soon(window, cx);
	}

	fn reload_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		cx.spawn_in(window, async move |this, cx| {
			for wait in RELOAD_AFTER {
				cx.background_executor().timer(wait).await;
				let _ = this.update(cx, |pane, cx| pane.reload(cx));
			}
		})
		.detach();
	}

	/// Say what became of a paste of `clip`. The daemon may have taken one of
	/// its requests and refused the next, or not answered it.
	fn pasted(
		&mut self,
		sent: Option<Sent>,
		clip: &Clip,
		move_files: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let verb = if move_files { "move" } else { "copy" };
		let names: Vec<&str> = clip.names.iter().map(String::as_str).collect();
		let what = super::items_label(&names);
		let Some(sent) = sent else {
			let why = "the daemon runtime dropped the call";
			return self.unconfirmed(&format!("{verb} of {what}"), why, window, cx);
		};
		let partial = sent.refused.is_some() || sent.unconfirmed.is_some();
		if move_files && partial && !sent.requested.is_empty() {
			Clipboard::moved(clip, &sent.requested, cx);
		}
		if let Some((items, why)) = &sent.unconfirmed {
			let mut body = format!("The daemon may have taken the request ({why}).");
			if !sent.requested.is_empty() {
				body.push_str(&format!(" Requested: {}.", names_label(&sent.requested)));
			}
			if !sent.unsent.is_empty() {
				body.push_str(&format!(" Not sent: {}.", names_label(&sent.unsent)));
			}
			let title = format!("Result unknown: {verb} of {}", names_label(items));
			self.error(title, body, cx);
			return self.reload_soon(window, cx);
		}
		match sent.refused {
			// A cut stays on the clipboard: the move is only queued.
			None => self.job_queued(format!("Requested {verb} of {what}"), window, cx),
			Some((_, error)) if sent.requested.is_empty() => {
				self.refused(format!("Could not paste {what}"), error, window, cx)
			}
			Some((refused, error)) => {
				let mut body = format!(
					"Requested {verb} of {}. Refused: {} ({error}).",
					names_label(&sent.requested),
					names_label(&refused),
				);
				if !sent.unsent.is_empty() {
					body.push_str(&format!(" Not sent: {}.", names_label(&sent.unsent)));
				}
				self.error("Only part of the paste was requested", body, cx);
				self.reload_soon(window, cx);
			}
		}
	}

	/// Whether file actions do nothing: a rename field or a dialog has the
	/// keys, or a search covers the folder. Explorer keys a field does not
	/// bind itself, such as Command-Backspace, still reach the pane, and must
	/// not act on the files behind it. A search keeps the folder's selection
	/// but hides its rows, and nothing may act on rows the user cannot see.
	/// Nor on rows of any folder but the one the session is on.
	pub(crate) fn is_busy(&self, cx: &App) -> bool {
		self.renaming.is_some()
			|| self.dialogs.read(cx).has_open()
			|| self.session.read(cx).is_searching()
			|| !self.shows_session_folder(cx)
	}

	/// Whether nothing may change files here: [`ExplorerPane::is_busy`], or
	/// a folder of another device, which is listed but read only for now:
	/// paste planning compares paths on this disk.
	pub(crate) fn cannot_change(&self, cx: &App) -> bool {
		self.is_busy(cx) || !self.folder_is_here()
	}

	/// A search covers the folder, or the pane is leaving it: end what is
	/// still open over its rows, a rename without committing it and a dialog
	/// as if canceled.
	pub(crate) fn close_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.end_rename(window, cx);
		self.dialogs
			.update(cx, |host, cx| host.dismiss_all(window, cx));
	}

	/// Run a menu row or the matching key.
	pub(crate) fn run_command(
		&mut self,
		command: MenuCommand,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let changes = matches!(
			command,
			MenuCommand::Rename | MenuCommand::Copy | MenuCommand::Cut | MenuCommand::NewFolder
		);
		if self.is_busy(cx) || (changes && self.cannot_change(cx)) {
			return;
		}
		match command {
			MenuCommand::Open => self.open_selected(cx),
			MenuCommand::QuickLook => window.dispatch_action(Box::new(QuickPreview), cx),
			MenuCommand::GetInfo => super::basics::toggle_inspector(window, cx),
			MenuCommand::NewFolder => self.new_folder(window, cx),
			MenuCommand::AddToLocations => self.add_to_locations(window, cx),
			MenuCommand::OpenWithDefault => {
				if let Some(path) = self
					.selected_rows(cx)
					.first()
					.and_then(|row| self.local_path(row))
				{
					cx.open_with_system(&path);
				}
			}
			MenuCommand::Reveal => {
				if let Some(path) = self
					.selected_rows(cx)
					.first()
					.and_then(|row| self.local_path(row))
				{
					cx.reveal_path(&path);
				}
			}
			MenuCommand::CopyPath => {
				if let Some(path) = self.selected_rows(cx).first().and_then(path_of) {
					cx.write_to_clipboard(ClipboardItem::new_string(
						path.to_string_lossy().into_owned(),
					));
				}
			}
			MenuCommand::Rename => self.start_rename(window, cx),
			MenuCommand::Copy => self.clip(ClipOp::Copy, cx),
			MenuCommand::Cut => self.clip(ClipOp::Cut, cx),
			MenuCommand::Paste => self.paste(false, window, cx),
			MenuCommand::Trash => self.trash(window, cx),
		}
	}

	/// Open the right-click menu for `row`, or the empty-space menu.
	pub(crate) fn show_menu(
		&mut self,
		row: Option<sd_native_model::RowId>,
		position: gpui::Point<gpui::Pixels>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let can_paste = Clipboard::has_files(cx);
		if !self.shows_session_folder(cx) {
			return;
		}
		let def = match row.and_then(|id| self.row(id, cx)) {
			Some(clicked) => file_menu(FileMenuState {
				count: self.selection.read(cx).len().max(1),
				is_dir: clicked.is_dir,
				physical: is_physical(&clicked),
				can_paste,
				can_add: clicked.is_dir && self.local_path(&clicked).is_some(),
			}),
			None => empty_space_menu(
				self.current_folder(cx).is_some() && !self.cannot_change(cx),
				can_paste,
			),
		};
		let pane = cx.entity().downgrade();
		sd_native_ui::menu::open_context_menu(window, cx, def, position, move |id, window, cx| {
			if let Some(command) = MenuCommand::from_id(id) {
				let _ = pane.update(cx, |pane, cx| pane.run_command(command, window, cx));
			}
		});
	}

	fn open_selected(&mut self, cx: &mut Context<Self>) {
		let rows = self.selected_rows(cx);
		let [row] = rows.as_slice() else { return };
		if row.is_dir {
			let mode = ExplorerMode::Browse(row.sd_path.clone());
			self.session
				.update(cx, |session, cx| session.navigate(mode, cx));
		} else if let Some(path) = self.local_path(row) {
			cx.open_with_system(&path);
		}
	}

	fn clip(&mut self, op: ClipOp, cx: &mut Context<Self>) {
		let rows = self.selected_rows(cx);
		let rows: Vec<&Row> = rows.iter().filter(|row| is_physical(row)).collect();
		if let Some(clip) = Clip::of(op, &rows) {
			Clipboard::set(Some(clip), cx);
		}
	}

	/// Paste the clipboard into the folder shown: a move after a cut or with
	/// `move_files`, a copy otherwise. Names already there open the conflict
	/// dialog; nothing is ever overwritten without its Replace.
	pub(crate) fn paste(&mut self, move_files: bool, window: &mut Window, cx: &mut Context<Self>) {
		if self.cannot_change(cx) || self.preparing_paste {
			return;
		}
		let Some(clip) = Clipboard::get(cx).cloned() else {
			return;
		};
		let Some(dest) = self.current_folder(cx) else {
			return;
		};
		let Some(window_cx) = WindowCx::get(window, cx) else {
			return;
		};
		let Some(library) = window_cx.library_id else {
			return;
		};
		let explorer = window_cx.clients.explorer.clone();
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		// Ask for the folder now, hidden names too, so the dialog names what
		// is really there.
		let input = DirectoryListingInput {
			path: dest.clone(),
			limit: None,
			include_hidden: Some(true),
			sort_by: DirectorySortBy::Name,
			folders_first: Some(false),
			overlay: None,
			offset: None,
			after: None,
		};
		self.preparing_paste = true;
		cx.spawn_in(window, async move |this, cx| {
			let call = async move {
				explorer
					.directory_listing(library, input)
					.await
					.map_err(|error| error.to_string())
			};
			let listing = on_daemon(runtime, call)
				.await
				.unwrap_or_else(|| Err("the daemon runtime dropped the listing".into()));
			let _ = this.update_in(cx, |pane, window, cx| {
				pane.preparing_paste = false;
				pane.paste_into(dest, listing, clip, move_files, window, cx)
			});
		})
		.detach();
	}

	fn paste_into(
		&mut self,
		dest: SdPath,
		listing: Result<DirectoryListingOutput, String>,
		clip: Clip,
		move_files: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let names: Vec<&str> = clip.names.iter().map(String::as_str).collect();
		let what = super::items_label(&names);
		let listing = match listing {
			Ok(listing) => listing,
			Err(why) => {
				self.error(format!("Could not paste {what}"), why, cx);
				return;
			}
		};
		// The user has gone elsewhere since: paste nothing there.
		if self.cannot_change(cx) || self.current_folder(cx).as_ref() != Some(&dest) {
			return;
		}
		let move_files = move_files || clip.op == ClipOp::Cut;
		let existing: Vec<Row> = listing.files.iter().map(Row::from).collect();
		let existing = existing.iter().map(|row| row.name.as_ref());
		let batches = match plan_paste(&clip.paths, &clip.names, existing, &dest, move_files) {
			PastePlan::Refused(why) => {
				self.toast(Toast::error(why), cx);
				return;
			}
			PastePlan::AlreadyHere => {
				self.toast(Toast::info("Already in this folder"), cx);
				return;
			}
			PastePlan::Send(batches) => batches,
		};
		let Some(target) = self.target(window, cx) else {
			return;
		};
		let clashes = batches.clashes.clone();
		let runtime = cx.try_global::<DaemonRuntime>().cloned();

		let choice = if clashes.is_empty() {
			None
		} else {
			let body = conflict_body(cx);
			let dialog = conflict_dialog(move_files, &clashes, body.clone());
			let (_, answer) = self
				.dialogs
				.update(cx, |host, cx| host.open(dialog, window, cx));
			Some((body, answer))
		};
		cx.spawn_in(window, async move |this, cx| {
			let choice = match choice {
				None => None,
				Some((body, answer)) => match answer.await {
					Ok(DialogResult::Confirmed) => {
						Some(body.read_with(cx, |body, _| body.choice()))
					}
					_ => return,
				},
			};
			let inputs = batches.inputs(move_files, choice);
			let sent = on_daemon(runtime, send_all(target.client, target.library, inputs)).await;
			let _ = this.update_in(cx, |pane, window, cx| {
				pane.pasted(sent, &clip, move_files, window, cx)
			});
		})
		.detach();
	}

	/// Move the selection to the Trash: at once for files, after a
	/// confirmation when a folder is among them.
	fn trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.delete(false, window, cx);
	}

	/// Delete the selection for good, behind the danger dialog.
	pub(crate) fn delete_permanently(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.delete(true, window, cx);
	}

	fn delete(&mut self, permanent: bool, window: &mut Window, cx: &mut Context<Self>) {
		if self.cannot_change(cx) {
			return;
		}
		let rows: Vec<Row> = self
			.selected_rows(cx)
			.into_iter()
			.filter(is_physical)
			.collect();
		if rows.is_empty() {
			return;
		}
		let Some(target) = self.target(window, cx) else {
			return;
		};
		let names: Vec<&str> = rows.iter().map(|row| row.name.as_ref()).collect();
		let dialog = if permanent {
			Some(permanent_delete_dialog(&names))
		} else if rows.iter().any(|row| row.is_dir) {
			Some(trash_dialog(&names))
		} else {
			None
		};
		let answer = match dialog {
			Some(dialog) => {
				self.dialogs
					.update(cx, |host, cx| host.open(dialog, window, cx))
					.1
			}
			// Files go to the Trash, which the user can empty or restore
			// from, with no dialog (as Finder does).
			None => {
				let (sender, answer) = sd_native_ui::dialog::oneshot::channel();
				sender.send(DialogResult::Confirmed);
				answer
			}
		};
		let input = delete_input(
			rows.iter().map(|row| row.sd_path.clone()).collect(),
			permanent,
		);
		let runtime = cx.try_global::<DaemonRuntime>().cloned();
		let what = super::items_label(&names);
		let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
		let (verb, op) = if permanent {
			("delete", format!("permanent delete of {what}"))
		} else {
			("trash", format!("move of {what} to the Trash"))
		};
		let folder = permanent && rows.iter().any(|row| row.is_dir);
		cx.spawn_in(window, async move |this, cx| {
			let answer = answer.await;
			let asked = folder && matches!(answer, Ok(DialogResult::Confirmed));
			if asked {
				let _ = this.update(cx, |pane, _| pane.folder_deletes.unanswered += 1);
			}
			let sent = on_daemon(
				runtime,
				delete_if_confirmed(
					target.client,
					target.library,
					input,
					std::future::ready(answer),
				),
			)
			.await
			.unwrap_or_else(|| Err(CommandError::dropped()));
			if asked {
				let _ = this.update(cx, |pane, _| {
					pane.folder_deletes.unanswered -= 1;
					if let Ok(Some(receipt)) = &sent {
						pane.folder_deletes.jobs.insert(receipt.id.to_string());
					}
				});
			}
			let _ = this.update_in(cx, |pane, window, cx| match sent {
				Ok(None) => {}
				Ok(Some(_)) => {
					// Not a selection made since the request went out.
					if pane.selected_rows(cx).iter().map(|row| row.id).eq(ids) {
						pane.selection.update(cx, |selection, cx| {
							selection.clear();
							cx.notify();
						});
					}
					pane.job_queued(format!("Requested {op}"), window, cx);
				}
				Err(CommandError::Refused(why)) => {
					pane.refused(format!("Could not {verb} {what}"), why, window, cx)
				}
				Err(CommandError::Unconfirmed(why)) => pane.unconfirmed(&op, &why, window, cx),
			});
		})
		.detach();
	}

	/// Put the rename field over the one selected row's name (R-FOP-8).
	pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let rows = self.selected_rows(cx);
		let [row] = rows.as_slice() else { return };
		if !is_physical(row) || self.renaming.is_some() {
			return;
		}
		let row = row.clone();
		let field = cx.new(|cx| RenameField::new(row, window, cx));
		let subscription = cx.subscribe_in(&field, window, Self::rename_event);
		self.show_editor(Some(&field), cx);
		self.renaming = Some((field, subscription));
	}

	fn show_editor(&self, field: Option<&Entity<RenameField>>, cx: &mut Context<Self>) {
		let editor =
			field.map(|field| (field.read(cx).row_id(), gpui::AnyView::from(field.clone())));
		let for_grid = editor.clone();
		let Some(views) = &self.views else { return };
		views
			.list
			.update(cx, |list, cx| list.set_name_editor(editor, cx));
		views
			.grid
			.update(cx, |grid, cx| grid.set_name_editor(for_grid, cx));
	}

	/// Leave rename mode. The explorer takes focus back from the field, but
	/// not from anywhere else it has gone since, such as the search field.
	pub(crate) fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if let Some((field, _)) = self.renaming.take() {
			self.show_editor(None, cx);
			if window.focused(cx).is_none() || field.focus_handle(cx).is_focused(window) {
				window.focus(&self.focus, cx);
			}
		}
	}

	/// Whether `field` is the open rename field. A search or a new rename may
	/// have replaced it while its request was out.
	fn is_open_field(&self, field: &Entity<RenameField>) -> bool {
		self.renaming
			.as_ref()
			.is_some_and(|(open, _)| open == field)
	}

	fn rename_event(
		&mut self,
		field: &Entity<RenameField>,
		event: &RenameEvent,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		match event {
			RenameEvent::Cancel => self.end_rename(window, cx),
			RenameEvent::Invalid(why) => {
				self.error("Could not rename", *why, cx);
				field.update(cx, |field, cx| field.refused(window, cx));
			}
			RenameEvent::Commit { new_name, .. } => {
				// The row is no longer on screen to be renamed.
				if !self.shows_session_folder(cx) || !self.folder_is_here() {
					self.end_rename(window, cx);
					return;
				}
				let Some(target) = self.target(window, cx) else {
					field.update(cx, |field, cx| field.refused(window, cx));
					return;
				};
				let row = field.read(cx).row().clone();
				let input = rename_input(&row, new_name.clone());
				let runtime = cx.try_global::<DaemonRuntime>().cloned();
				let field = field.clone();
				let (old, new) = (row.name.to_string(), new_name.clone());
				cx.spawn_in(window, async move |this, cx| {
					let client = target.client.clone();
					let sent = on_daemon(runtime, async move {
						client
							.rename(target.library, input)
							.await
							.map_err(CommandError::from)
					})
					.await
					.unwrap_or_else(|| Err(CommandError::dropped()));
					let _ = this.update_in(cx, |pane, window, cx| match sent {
						Ok(_) => {
							field.update(cx, |field, _| field.finished());
							if pane.is_open_field(&field) {
								pane.end_rename(window, cx);
							}
							let requested = format!("Requested rename of '{old}' to '{new}'");
							pane.job_queued(requested, window, cx);
						}
						// Nothing to correct: the row may have its new name.
						Err(CommandError::Unconfirmed(why)) => {
							field.update(cx, |field, _| field.finished());
							if pane.is_open_field(&field) {
								pane.end_rename(window, cx);
							}
							let op = format!("rename of '{old}' to '{new}'");
							pane.unconfirmed(&op, &why, window, cx);
						}
						// The field stays open for a correction (R-FOP-11).
						Err(CommandError::Refused(why)) => {
							pane.refused("Could not rename", why, window, cx);
							if pane.is_open_field(&field) {
								field.update(cx, |field, cx| field.refused(window, cx));
							}
						}
					});
				})
				.detach();
			}
		}
	}

	/// End rename when its row leaves the selection (R-FOP-12), unless a
	/// rename is already on its way.
	pub(crate) fn selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some((field, _)) = &self.renaming else {
			return;
		};
		let (row, saving) = {
			let field = field.read(cx);
			(field.row_id(), field.is_saving())
		};
		if !saving && !self.selection.read(cx).contains(row) {
			self.end_rename(window, cx);
		}
	}
}

#[cfg(test)]
mod tests;
