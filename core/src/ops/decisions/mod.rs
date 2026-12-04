//! # Decisions
//!
//! `core::ops::decisions` asks a local decision model typed questions about
//! files and stores every option's probability. A decision model such as
//! Cloudflare's Clef-Flash reads a state (text, JSON or images) and a schema
//! of `choice`, `score` and `noul` questions, and answers all of them in one
//! forward pass with no free text, so an answer is a distribution a client
//! can threshold rather than prose it has to parse.
//!
//! Schemas are data: the built-in ones (document type, photo triage, image
//! tags, duplicate keeper) and any JSON file under `<data dir>/decisions/`.
//! Answers live in the source's `decisions.db`, the generation half of its
//! store, stamped with the file's size and mtime, the schema version and the
//! model, so a changed file or a new schema version is pending again and the
//! whole file can be thrown away and asked for again.
//!
//! The model runs on this device. The only backend is Ollama on a loopback
//! address, and the library can turn decisions off. Nothing runs on its own:
//! a job starts when a person asks for one schema over a path or selection
//! with `decisions.run`, the same on-demand rule footage work follows.
//!
//! ## Example
//! ```json
//! { "paths": [{ "Physical": { "device_slug": "local", "path": "/Users/me/Documents" } }], "schema": "document_type" }
//! ```
//! sent as the `decisions.run` library action queues one job that asks every
//! document under the folder what kind it is. `decisions.get` then answers
//! each file's distribution, for example `invoice: 0.94, receipt: 0.03`.

pub mod backend;
pub mod config;
pub mod decide;
pub mod get;
pub mod job;
pub mod run;
pub mod schema;
pub mod state;

#[cfg(test)]
mod tests;
