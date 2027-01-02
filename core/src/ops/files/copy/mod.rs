//! Modular file copy operations using the Strategy Pattern

pub mod action;
mod carry;
pub mod database;
pub mod input;
mod itself;
pub mod job;
mod link;
mod merged;
pub mod metadata;
pub mod output;
mod own;
mod paths;
mod place;
pub mod preflight;
pub mod routing;
pub mod strategy;
#[cfg(test)]
mod tests;

pub(crate) use carry::{remove_settled, special_file, Counterpart, Stamp};
pub(crate) use itself::{
	refuse_file_on_itself, refuse_folder_in_itself, refuse_mirror_over_source,
	refuse_replacing_own_target,
};
pub use job::{CopyError, CopyOptions, CopyProgress, FileCopyJob, MoveMode};
pub(crate) use link::{recreate as recreate_link, remove as remove_link};
pub use metadata::{CopyFileEntry, CopyFileStatus, CopyJobMetadata};
pub use output::FileCopyActionOutput;
pub(crate) use own::OwnItems;
pub(crate) use place::{across_volumes, before_reading, before_unlinking};
#[cfg(test)]
pub(crate) use place::{assert_unlink_hook_ran, when_across_volumes, when_placing, when_unlinking};
pub use place::{Placing, WhenTaken};
pub use routing::{CopyStrategyMetadata, CopyStrategyRouter};
pub use strategy::{
	CopyStrategy, LocalMoveStrategy, LocalStreamCopyStrategy, RemoteTransferStrategy,
};

// Re-export for backward compatibility
pub use job::MoveJob;
