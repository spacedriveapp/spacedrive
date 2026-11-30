//! Domain strings: KDF contexts, AAD prefixes and signed-message prefixes.
//!
//! KDF contexts carry a date and AAD prefixes do not. Both are ASCII with no
//! terminator and no length prefix. Changing any of them is a new spec major
//! version.

pub const KDF_INDEX: &str = "spacedrive 2026-11 index-encrypt v1";
pub const KDF_FILE_KEY_WRAP: &str = "spacedrive 2026-11 file-key-wrap v1";
pub const KDF_DRIVE_NAME: &str = "spacedrive 2026-11 drive-name v1";
pub const KDF_CHUNK: &str = "spacedrive 2026-11 chunk-encrypt v1";
pub const KDF_CHUNK_NONCE: &str = "spacedrive 2026-11 chunk-nonce v1";
pub const KDF_FILE_MANIFEST: &str = "spacedrive 2026-11 file-manifest v1";
pub const KDF_RECOVERY_WRAP: &str = "spacedrive recovery-wrap v1";

pub const AAD_CHUNK: &[u8] = b"spacedrive chunk v1";
pub const AAD_ROOT: &[u8] = b"spacedrive root v1";
pub const AAD_DIRECTORY: &[u8] = b"spacedrive directory v1";
pub const AAD_DEVICE_LIST: &[u8] = b"spacedrive device-list v1";
pub const AAD_FILE_KEY: &[u8] = b"spacedrive file-key v1";
pub const AAD_FILE_MANIFEST: &[u8] = b"spacedrive file-manifest v1";
pub const AAD_CHUNK_LIST: &[u8] = b"spacedrive chunk-list v1";
pub const AAD_DRIVE_NAME: &[u8] = b"spacedrive drive-name v1";

pub const HPKE_INFO_DRIVE_KEY: &[u8] = b"spacedrive drive-key v1";
pub const SIGNED_WRAP: &[u8] = b"spacedrive wrap v1";
pub const RECOVERY_ID: &[u8] = b"spacedrive recovery-id v1";

/// Prefix for test key seeds. Keys derived from it are public and must never
/// protect a real drive.
pub const TEST_VECTOR_PREFIX: &str = "spacedrive test vector: ";
