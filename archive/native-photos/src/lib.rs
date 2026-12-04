//! Photos: Spacedrive's native GPUI app.
//!
//! One window, one grid. Photos does not browse by itself. It follows a
//! Spacedrive file explorer window through the daemon's navigation focus, so
//! navigating in the explorer re-renders this window as the media view of that
//! folder. All daemon traffic runs through the async data plane in [`data`];
//! the frame loop only ever reads snapshots.
//!
//! Following is a toggle. Off, the window holds whatever folder it is showing.
//! `SD_NATIVE_FOCUS_GROUP` picks which group to follow (windows launched from
//! one explorer share its group); `SD_NATIVE_INSTANCE` selects a named daemon
//! instance.
//!
//! Tiles come from the daemon's thumbnail hot tier: this process maps the
//! source's cache file read-only and uploads slots straight to the atlas, and
//! never writes to it. `SD_GRID_BENCH=1` runs the scripted flywheel benchmark
//! over synthetic tiles (stats to stderr, quits when done); `SD_GRID_CELLS`
//! overrides the synthetic cell count.
//!
//! Photos selects the way the explorer does, and tags what is selected in
//! [`tag_mode`]: T enters it, the number keys toggle the palette's tags, and
//! Esc leaves it. Space shows the original under the cursor in
//! [`quick_look`], and the preview follows the cursor while it is open.
//!
//! The views live in this library so the dev-only preview crate
//! (`apps/native/preview`) can render them to PNG without being linked into
//! the app (`PREVIEWS.md`).

#[allow(dead_code)]
pub mod assets;
pub mod clock;
pub mod data;
pub mod grid;
pub mod photos;
pub mod quick_look;
pub mod source;
pub mod tag_mode;
pub mod theme;
#[allow(dead_code)]
pub mod tokens;
pub mod ui;
pub mod wire;
