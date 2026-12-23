//! What one explorer pane is looking at and how, React's explorer context
//! (`routes/explorer/context.tsx`): the place, its history, and the view
//! settings. A pane holds it as an entity; views observe it.
//!
//! Defaults are React's: grid view (`context.tsx:1008`), grid size 120 and
//! folders not first (`defaultViewSettings`, `context.tsx:268-278`), sorted by
//! name (`context.tsx:456`). Bodies are simple; W1-2 (SD-120) fills them in.

use gpui::{px, Context, Pixels, SharedString};

use sd_native_services::wire::{DirectorySortBy, SdPath};

/// The explorer views wave 1 builds. React also has media, column, size and
/// knowledge views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
	List,
	#[default]
	Grid,
}

/// Where a pane is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerMode {
	/// A folder.
	Browse(SdPath),
	/// A search, by its query text.
	Search(SharedString),
}

/// React's `gridSize` default.
pub const DEFAULT_GRID_SIZE: Pixels = px(120.0);

pub struct ExplorerSession {
	mode: ExplorerMode,
	back: Vec<ExplorerMode>,
	forward: Vec<ExplorerMode>,
	pub view_mode: ViewMode,
	pub sort: DirectorySortBy,
	pub folders_first: bool,
	pub show_hidden: bool,
	pub grid_size: Pixels,
}

impl ExplorerSession {
	pub fn new(mode: ExplorerMode) -> Self {
		ExplorerSession {
			mode,
			back: Vec::new(),
			forward: Vec::new(),
			view_mode: ViewMode::default(),
			sort: DirectorySortBy::Name,
			folders_first: false,
			show_hidden: false,
			grid_size: DEFAULT_GRID_SIZE,
		}
	}

	pub fn mode(&self) -> &ExplorerMode {
		&self.mode
	}

	/// The folder being browsed; none while searching.
	pub fn path(&self) -> Option<&SdPath> {
		match &self.mode {
			ExplorerMode::Browse(path) => Some(path),
			ExplorerMode::Search(_) => None,
		}
	}

	pub fn can_go_back(&self) -> bool {
		!self.back.is_empty()
	}

	pub fn can_go_forward(&self) -> bool {
		!self.forward.is_empty()
	}

	/// Go to `mode`, pushing the current place onto the back stack.
	pub fn navigate(&mut self, mode: ExplorerMode, cx: &mut Context<Self>) {
		if self.push(mode) {
			cx.notify();
		}
	}

	pub fn go_back(&mut self, cx: &mut Context<Self>) {
		if self.step_back() {
			cx.notify();
		}
	}

	pub fn go_forward(&mut self, cx: &mut Context<Self>) {
		if self.step_forward() {
			cx.notify();
		}
	}

	fn push(&mut self, mode: ExplorerMode) -> bool {
		if mode == self.mode {
			return false;
		}
		let previous = std::mem::replace(&mut self.mode, mode);
		self.back.push(previous);
		self.forward.clear();
		true
	}

	fn step_back(&mut self) -> bool {
		let Some(previous) = self.back.pop() else {
			return false;
		};
		let current = std::mem::replace(&mut self.mode, previous);
		self.forward.push(current);
		true
	}

	fn step_forward(&mut self) -> bool {
		let Some(next) = self.forward.pop() else {
			return false;
		};
		let current = std::mem::replace(&mut self.mode, next);
		self.back.push(current);
		true
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::local;

	use super::*;

	#[test]
	fn opens_with_react_defaults() {
		let session = ExplorerSession::new(ExplorerMode::Browse(local("/")));
		assert_eq!(session.view_mode, ViewMode::Grid);
		assert_eq!(session.sort, DirectorySortBy::Name);
		assert_eq!(session.grid_size, px(120.0));
		assert!(!session.folders_first);
		assert!(!session.show_hidden);
		assert_eq!(session.path(), Some(&local("/")));
	}

	#[test]
	fn back_and_forward() {
		let mut session = ExplorerSession::new(ExplorerMode::Browse(local("/a")));
		assert!(session.push(ExplorerMode::Browse(local("/b"))));
		assert!(!session.push(ExplorerMode::Browse(local("/b"))));
		assert!(session.push(ExplorerMode::Search("cat".into())));
		assert_eq!(session.path(), None);

		assert!(session.step_back());
		assert_eq!(session.path(), Some(&local("/b")));
		assert!(session.can_go_forward());
		assert!(session.step_back());
		assert!(!session.step_back());

		// Going somewhere new drops the forward stack.
		assert!(session.push(ExplorerMode::Browse(local("/c"))));
		assert!(!session.can_go_forward());
		assert!(!session.step_forward());
	}
}
