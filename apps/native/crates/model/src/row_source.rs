//! Where a view's rows come from. A view reads rows by index and finds them
//! by id; it never learns whether they came from a folder, a search or a
//! fixture. [`VecRowSource`] is the simplest source, for tests and previews.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::{Rc, Weak};

use gpui::Subscription;

use crate::{Row, RowId};

/// What changed in a source, by index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowChange {
	/// Everything may have changed: read the source again.
	Reset,
	Inserted(Range<usize>),
	Removed(Range<usize>),
	Updated(Range<usize>),
}

pub trait RowSource: 'static {
	/// How many rows the source has, loaded or not.
	fn len(&self) -> usize;
	fn is_empty(&self) -> bool {
		self.len() == 0
	}
	/// The row at `index`, if the source has it loaded.
	fn row(&self, index: usize) -> Option<&Row>;
	/// The rows a view shows now, so a paged source loads them. Views call
	/// it every frame with their visible range; a source that holds every
	/// row ignores it.
	fn request(&self, _range: Range<usize>) {}
	/// Where the row with `id` is now.
	fn locate(&self, id: RowId) -> Option<usize>;
	/// Call `callback` on every change until the subscription drops. A
	/// callback must not subscribe to or unsubscribe from the same source.
	fn on_change(&self, callback: Box<dyn FnMut(&RowChange)>) -> Subscription;
}

type Callbacks = Rc<RefCell<Vec<Option<Box<dyn FnMut(&RowChange)>>>>>;

/// Rows held in memory.
#[derive(Default)]
pub struct VecRowSource {
	rows: Vec<Row>,
	callbacks: Callbacks,
}

impl VecRowSource {
	pub fn new(rows: Vec<Row>) -> Self {
		VecRowSource {
			rows,
			callbacks: Callbacks::default(),
		}
	}

	/// Replace every row, and tell subscribers to read again.
	pub fn set_rows(&mut self, rows: Vec<Row>) {
		self.rows = rows;
		self.emit(&RowChange::Reset);
	}

	fn emit(&self, change: &RowChange) {
		for callback in self.callbacks.borrow_mut().iter_mut().flatten() {
			callback(change);
		}
	}
}

impl RowSource for VecRowSource {
	fn len(&self) -> usize {
		self.rows.len()
	}

	fn row(&self, index: usize) -> Option<&Row> {
		self.rows.get(index)
	}

	fn locate(&self, id: RowId) -> Option<usize> {
		self.rows.iter().position(|row| row.id == id)
	}

	fn on_change(&self, callback: Box<dyn FnMut(&RowChange)>) -> Subscription {
		let slot = {
			let mut callbacks = self.callbacks.borrow_mut();
			callbacks.push(Some(callback));
			callbacks.len() - 1
		};
		let callbacks: Weak<_> = Rc::downgrade(&self.callbacks);
		Subscription::new(move || {
			if let Some(callbacks) = callbacks.upgrade() {
				if let Some(entry) = callbacks.borrow_mut().get_mut(slot) {
					*entry = None;
				}
			}
		})
	}
}

#[cfg(test)]
mod tests {
	use std::cell::Cell;

	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	fn rows(names: &[&str]) -> Vec<Row> {
		let dir = local("/Users/demo");
		names
			.iter()
			.map(|name| Row::from(&file(&dir, name, EntryKind::File)))
			.collect()
	}

	#[test]
	fn reads_and_locates_rows() {
		let source = VecRowSource::new(rows(&["a.txt", "b.txt"]));
		assert_eq!(source.len(), 2);
		assert!(!source.is_empty());
		let b = source.row(1).expect("row 1").id;
		assert_eq!(source.locate(b), Some(1));
		assert!(source.row(2).is_none());
	}

	#[test]
	fn tells_subscribers_until_they_drop() {
		let mut source = VecRowSource::new(Vec::new());
		let seen = Rc::new(Cell::new(0));
		let counter = seen.clone();
		let subscription = source.on_change(Box::new(move |change| {
			assert_eq!(change, &RowChange::Reset);
			counter.set(counter.get() + 1);
		}));
		source.set_rows(rows(&["a.txt"]));
		assert_eq!(seen.get(), 1);
		drop(subscription);
		source.set_rows(Vec::new());
		assert_eq!(seen.get(), 1);
	}
}
