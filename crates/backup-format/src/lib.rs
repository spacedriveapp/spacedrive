//! # Backup format
//!
//! `sd-backup-format` is the only place backup bytes are produced or parsed:
//! key derivation, chunking, object encryption, object names, the plaintext
//! records and their canonical JSON, signatures, wrapped drive keys, recovery
//! blobs and the two content hashes. Every function is pure. There is no
//! network, no filesystem and no async here, so a second implementation can
//! be checked against the vector files in `vectors/` byte for byte.
//!
//! This is a draft of spec version 1. Choices the spec leaves open (the
//! FastCDC variant, the zstd level, the index decompression cap, the device
//! id grammar and the keyring serialization inside a recovery blob) are
//! pinned here provisionally so vectors can exist, and each one is named
//! where it is pinned. Chain verification across device list and root
//! versions is not part of this crate yet.
//!
//! ## Example
//! ```rust
//! use sd_backup_format::{chunk, keys::FileKey};
//!
//! let file_key = FileKey::from_bytes([7; 32]);
//! let sub = sd_backup_format::keys::derive_file(&file_key);
//! let sealed = chunk::seal_chunk(&sub, b"hello");
//! let opened = chunk::open_chunk(&sub, &sealed.name, &sealed.bytes).unwrap();
//! assert_eq!(opened, b"hello");
//! ```

pub mod b64;
pub mod canonical;
pub mod chunk;
pub mod domain;
pub mod entropy;
pub mod error;
pub mod hash;
pub mod ids;
pub mod keys;
pub mod model;
pub mod object;
pub mod recovery;
pub mod sign;
pub mod vectors;
pub mod wrap;

pub use error::FormatError;

/// The spec major version this crate writes and reads.
pub const SPEC_VERSION: u32 = 1;
