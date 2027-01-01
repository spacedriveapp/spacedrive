//! File delete operations

pub mod action;
mod compared;
mod duplicates;
pub mod input;
pub mod job;
pub mod output;
mod preflight;
pub(crate) use preflight::last_copies;
pub mod strategy;
#[cfg(test)]
mod tests;
mod trashed;
mod verify;

pub use action::FileDeleteAction;
pub use input::{DeleteTargets, Duplicates, FileDeleteInput, Keep};
pub use job::*;
pub use output::FileDeleteOutput;
pub use strategy::{DeleteResult, DeleteStrategy, LocalDeleteStrategy};
