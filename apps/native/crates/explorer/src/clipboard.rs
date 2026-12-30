//! The explorer's file clipboard, React's `useClipboard`
//! (`hooks/useClipboard.ts:1-90@723724b`, R-FOP-1): app-internal, it holds
//! `sd_path`s with copy or cut, survives navigation and is lost on quit. It
//! never touches the OS clipboard (G-FOP-2); "Copy path" in the file menu is
//! the one thing that writes there.
//!
//! One clipboard per app, as React's store is one per page: copy in one
//! window, paste in another.
//!
//! A pasted cut stays here: the daemon only says the move was queued, and a
//! cut may be cleared (R-FOP-2) only once the move is known to have worked.
//! A move the daemon took only in part leaves the rest here
//! ([`Clipboard::moved`]): core refuses a whole move when one source is gone.

use gpui::{App, Global};

use sd_native_model::Row;
use sd_native_services::wire::SdPath;

/// Whether a paste copies or moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipOp {
	Copy,
	Cut,
}

/// What the clipboard holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
	pub op: ClipOp,
	pub paths: Vec<SdPath>,
	/// The names of `paths`, in the same order, for the conflict check.
	pub names: Vec<String>,
	/// Every item is a folder (React's `foldersOnly`).
	pub folders_only: bool,
}

impl Clip {
	/// `rows` on the clipboard as `op`. `None` when there are none.
	pub fn of(op: ClipOp, rows: &[&Row]) -> Option<Clip> {
		if rows.is_empty() {
			return None;
		}
		Some(Clip {
			op,
			paths: rows.iter().map(|row| row.sd_path.clone()).collect(),
			names: rows.iter().map(|row| row.name.to_string()).collect(),
			folders_only: rows.iter().all(|row| row.is_dir),
		})
	}

	pub fn len(&self) -> usize {
		self.paths.len()
	}

	pub fn is_empty(&self) -> bool {
		self.paths.is_empty()
	}
}

/// The app's clipboard.
#[derive(Default)]
pub struct Clipboard(Option<Clip>);

impl Global for Clipboard {}

impl Clipboard {
	pub fn get(cx: &App) -> Option<&Clip> {
		cx.try_global::<Clipboard>()?.0.as_ref()
	}

	/// Whether a paste has anything to paste.
	pub fn has_files(cx: &App) -> bool {
		Self::get(cx).is_some_and(|clip| !clip.is_empty())
	}

	pub fn set(clip: Option<Clip>, cx: &mut App) {
		cx.default_global::<Clipboard>().0 = clip;
	}

	/// A move of `clip` was requested for `requested` alone: drop those, so
	/// a paste sends the others. Does nothing when the clipboard holds
	/// something else by now.
	pub fn moved(clip: &Clip, requested: &[SdPath], cx: &mut App) {
		if Self::get(cx) != Some(clip) {
			return;
		}
		let (paths, names) = clip
			.paths
			.iter()
			.cloned()
			.zip(clip.names.iter().cloned())
			.filter(|(path, _)| !requested.contains(path))
			.unzip();
		let rest = Clip {
			paths,
			names,
			..clip.clone()
		};
		Self::set((!rest.is_empty()).then_some(rest), cx);
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	#[test]
	fn a_clip_keeps_paths_names_and_folders_only() {
		let dir = local("/tmp/scratch");
		let a = Row::from(&file(&dir, "a.txt", EntryKind::File));
		let docs = Row::from(&file(&dir, "Docs", EntryKind::Directory));
		assert_eq!(Clip::of(ClipOp::Copy, &[]), None);

		let clip = Clip::of(ClipOp::Cut, &[&a, &docs]).expect("clip");
		assert_eq!(clip.len(), 2);
		assert_eq!(clip.names, ["a.txt", "Docs"]);
		assert_eq!(clip.paths[0], a.sd_path);
		assert!(!clip.folders_only);
		assert!(Clip::of(ClipOp::Copy, &[&docs]).expect("clip").folders_only);
	}
}
