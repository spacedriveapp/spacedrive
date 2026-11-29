//! Turn a paired device's remote agent writes on or off.
//!
//! A paired device can call this device's ops over remote ops, but the
//! agent write ops are refused unless the owner opted that device in here.
//! Grant minting stays refused from every peer whatever this says, so an
//! opted-in device still writes only with a grant minted on this device.

pub mod action;
pub mod input;
pub mod output;

pub use action::*;
pub use input::*;
pub use output::*;
