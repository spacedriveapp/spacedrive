//! Row sources over the daemon, one per kind of listing. Each turns a wire
//! listing into [`crate::Row`]s behind [`crate::RowSource`].

pub mod dir;
pub mod search;
