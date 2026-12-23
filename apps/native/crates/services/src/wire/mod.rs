//! # Wire mirrors
//!
//! The daemon's wire shapes, as the native client reads and writes them, one
//! file per domain. The source of truth is sd-core: every type here mirrors a
//! core op input, op output, resource or constant, and carries only the fields
//! the client reads. Depending on the structs themselves would compile the
//! whole core into the app. Serde ignores fields a mirror leaves out, and every
//! input serializes to the JSON the core type would.
//!
//! sd-core compiles this module into `core/tests/native_wire_test.rs`, which
//! encodes real core values and decodes them here, decodes the inputs here as
//! the core types, and checks each method name against core's `Wire`. A change
//! to a mirrored core type that breaks the client fails core CI. These files
//! import nothing outside this module, so they compile in both crates.
//!
//! To read a new core type, add the mirror to its domain file (or a new file
//! declared below) and a case to the core test.

mod devices;
mod events;
mod files;
mod files_ops;
mod layouts;
mod libraries;
mod navigation;
mod paths;
mod search;
mod sources;
mod status;
mod tags;
mod thumbs;
mod volumes;

use serde::Serialize;

// No case in core's drift test reads these yet.
#[allow(unused_imports)]
pub use devices::*;
pub use events::*;
pub use files::*;
// No case in core's drift test reads these yet.
#[allow(unused_imports)]
pub use files_ops::*;
// No case in core's drift test reads these yet.
#[allow(unused_imports)]
pub use layouts::*;
pub use libraries::*;
pub use navigation::*;
pub use paths::*;
pub use search::*;
pub use sources::*;
pub use status::*;
pub use tags::*;
pub use thumbs::*;
// No case in core's drift test reads these yet.
#[allow(unused_imports)]
pub use volumes::*;

/// An op input, and the daemon method it is sent under.
///
/// Core's `Wire` trait plays this part for core's own types. The mirrors
/// cannot implement it: core's impls name op inputs through associated types,
/// which rustc cannot rule out as overlapping with a type defined here.
pub trait Op: Serialize {
	const METHOD: &'static str;
}
