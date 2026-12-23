//! Test helper modules for integration tests

#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod event_collector;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod exif_fixture;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod indexing_harness;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod snapshot;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod sync_harness;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod sync_transport;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod test_data;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod test_volumes;
#[allow(dead_code)] // shared helper: each test binary uses only a subset
pub mod wait;

#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use event_collector::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use exif_fixture::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use indexing_harness::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use snapshot::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use sync_harness::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use sync_transport::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use test_data::*;
#[allow(unused_imports)] // shared helper: each test binary uses only a subset
pub use wait::*;
