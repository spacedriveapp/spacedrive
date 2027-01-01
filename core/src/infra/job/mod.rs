//! Job system for Spacedrive
//!
//! Provides a minimal-boilerplate job execution framework built on top of the task-system.

pub mod context;
pub mod database;
pub mod error;
pub mod executor;
pub mod generic_progress;
pub mod handle;
pub mod journal;
pub mod logger;
pub mod manager;
pub mod output;
pub mod progress;
pub mod registry;
#[cfg(test)]
pub(crate) mod resume_tests;
pub mod traits;
pub mod types;

// Re-export commonly used types
pub mod prelude {
	pub use super::{
		context::JobContext,
		error::{JobError, JobResult},
		generic_progress::{GenericProgress, ToGenericProgress},
		handle::JobHandle,
		output::JobOutput,
		progress::{JobProgress, Progress},
		traits::{Job, JobHandler},
		types::{JobId, JobInfo, JobStatus},
	};

	// Re-export derive macros
	pub use job_derive::Job;
}

pub use manager::JobManager;
pub use registry::JobRegistry;
pub use types::{JobInfo, JobStatus};
