//! Wire operations for the worktree snapshot scheduler.
//!
//! Unstable. Nothing registers worktrees with the scheduler yet, so both
//! operations answer "not registered" until the binding layer does.

pub mod flush;
pub mod status;
