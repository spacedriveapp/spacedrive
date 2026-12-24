//! Back and forward history for [`crate::ExplorerSession`], as React's
//! explorer keeps it: going somewhere new pushes the current place onto the
//! back stack and drops the forward stack; back and forward move one place
//! between the stacks.

/// The places behind and ahead of the current one. The current place is
/// held by the caller and passed in, so the history never disagrees with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History<T> {
	back: Vec<T>,
	forward: Vec<T>,
}

impl<T> Default for History<T> {
	fn default() -> Self {
		History {
			back: Vec::new(),
			forward: Vec::new(),
		}
	}
}

impl<T: PartialEq> History<T> {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn can_go_back(&self) -> bool {
		!self.back.is_empty()
	}

	pub fn can_go_forward(&self) -> bool {
		!self.forward.is_empty()
	}

	/// Go from `current` to `next`. False, and nothing changes, when `next`
	/// is where `current` already is.
	pub fn push(&mut self, current: &mut T, next: T) -> bool {
		if next == *current {
			return false;
		}
		let previous = std::mem::replace(current, next);
		self.back.push(previous);
		self.forward.clear();
		true
	}

	/// Step back one place. False when there is none.
	pub fn back(&mut self, current: &mut T) -> bool {
		let Some(previous) = self.back.pop() else {
			return false;
		};
		let left = std::mem::replace(current, previous);
		self.forward.push(left);
		true
	}

	/// Step forward one place. False when there is none.
	pub fn forward(&mut self, current: &mut T) -> bool {
		let Some(next) = self.forward.pop() else {
			return false;
		};
		let left = std::mem::replace(current, next);
		self.back.push(left);
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn push_back_forward() {
		let mut history = History::new();
		let mut at = "a";
		assert!(history.push(&mut at, "b"));
		assert!(!history.push(&mut at, "b"));
		assert!(history.push(&mut at, "c"));
		assert!(history.back(&mut at));
		assert_eq!(at, "b");
		assert!(history.can_go_forward());
		assert!(history.forward(&mut at));
		assert_eq!(at, "c");
		assert!(!history.forward(&mut at));
		assert!(history.back(&mut at));
		assert!(history.back(&mut at));
		assert_eq!(at, "a");
		assert!(!history.back(&mut at));
		assert!(history.push(&mut at, "d"));
		assert!(!history.can_go_forward());
	}
}
