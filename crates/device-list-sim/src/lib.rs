//! # Device list simulator
//!
//! `sd-device-list-sim` is a standalone, test-only model of the backup
//! device list: honest devices, an attacker that holds hostile and stolen
//! keys, and a backend that serves whatever the attacker uploads. It runs
//! randomized scenarios against the reader rules and checks four invariants
//! after every step:
//!
//! 1. A key an honest device revoked is never listed again.
//! 2. A revocation is never undone.
//! 3. Every honest reader reaches the same verdict on the same objects.
//! 4. No honest writer wedges for good.
//!
//! The model covers chain repair, root records and `root_basis`, garbage
//! heads, hosted committed numbers and hosted revocation lag. `walk` checks
//! separately that the head walk gives the same verdict under any work cap
//! and any restarts, which is why the device list model can treat every
//! walk as instant.
//!
//! It also checks the claims the format makes about recovery membership, so
//! a false claim shows up as a shrunk counterexample.
//!
//! `Rules::REV14` is the default rule set. Rev 13 as written stays available
//! as `Rules::REV13_LITERAL` and `Rules::REV13_SEGMENT`, and
//! `tests/rev13_regression.rs` pins the shapes that break it. The crate links nothing
//! from the engine, so it can model rules the engine has not built yet.
//!
//! ## Example
//! ```rust
//! use sd_device_list_sim::{Rules, Scenario, Sim};
//!
//! let sc: Scenario = "h1m1;X0.0..0.;A0.0".parse().unwrap();
//! let out = Sim::run(Rules::REV13_SEGMENT, &sc);
//! assert!(out.violations.iter().all(|v| !v.kind.is_security()));
//! ```

pub mod build;
pub mod campaign;
pub mod check;
pub mod fork;
pub mod model;
pub mod ops;
pub mod rng;
pub mod roots;
pub mod rules;
pub mod scenario;
pub mod shrink;
pub mod walk;

pub use build::Builder;
pub use check::{Kind, Violation};
pub use rules::{ClosureRule, Rules, UnionRule};
pub use scenario::{Op, Outcome, Scenario, Settled, Sim};
