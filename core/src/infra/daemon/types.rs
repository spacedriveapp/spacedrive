//! Daemon protocol envelopes. The definitions live in `sd-core-types` so
//! clients can speak the protocol without linking core; these aliases fill
//! in core's event and path types.

pub use sd_core_types::{DaemonError, LogFilter};

/// A request with event subscriptions scoped by core's [`SdPath`].
///
/// [`SdPath`]: crate::domain::SdPath
pub type DaemonRequest = sd_core_types::DaemonRequest<crate::domain::SdPath>;

/// Event subscription criteria scoped by core's [`SdPath`].
///
/// [`SdPath`]: crate::domain::SdPath
pub type EventFilter = sd_core_types::EventFilter<crate::domain::SdPath>;

/// A response carrying core's [`Event`].
///
/// [`Event`]: crate::infra::event::Event
pub type DaemonResponse = sd_core_types::DaemonResponse<crate::infra::event::Event>;
