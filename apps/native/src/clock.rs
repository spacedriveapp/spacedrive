//! The time views read as "now".
//!
//! A view that shows a time relative to now ("2 days ago") reads it here, never
//! from the system clock directly. The app leaves it on the system clock; the
//! preview pins it, so a relative date renders the same on every machine and
//! every day.

use std::sync::OnceLock;
use std::time::SystemTime;

static PINNED: OnceLock<SystemTime> = OnceLock::new();

/// The current time, or the pinned time once one is pinned.
pub fn now() -> SystemTime {
	PINNED.get().copied().unwrap_or_else(SystemTime::now)
}

/// Fix [`now`] at `at` for the rest of the process. The first pin wins.
pub fn pin(at: SystemTime) {
	let _ = PINNED.set(at);
}
// proof: no visual change (drop before merge)
