//! Plaintext records, as they are before canonicalization and encryption.
//!
//! Optional fields come in two kinds. Some are always present and may be
//! `null` (`parent_hash`, `prior_root_hash`, `candidate_hash`). Others are
//! absent when unused and never `null` (`role`, `expires_at`, `recovers`,
//! `repairs`, `root_basis`, `supersedes`, `authority_holder`); a record that
//! carries one of those as `null` is rejected when it is parsed.
//!
//! [`DeviceList::validate`] and friends check what one record can show on
//! its own. Whether a version follows from its parent is a chain rule and is
//! not checked here.

use serde::{de::Error, Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::{
	chunk::Chunking,
	ids::{
		CandidateHash, ContentHash, DeviceId, DriveId, Epoch, FileVersionId, Incarnation,
		ObjectName, Timestamp, Version,
	},
	FormatError, SPEC_VERSION,
};

/// The most entries one directory node holds, and the most chunks one file
/// manifest or chunk-list segment lists.
pub const PAGE_ENTRIES: usize = 16_384;

/// Deserializes a field that may be absent but never `null`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
	match Option::<T>::deserialize(d)? {
		Some(v) => Ok(Some(v)),
		None => Err(D::Error::custom("field is present with a null value")),
	}
}

macro_rules! fixed_tag {
	($name:ident, $value:literal) => {
		#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
		pub struct $name;

		impl Serialize for $name {
			fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
				s.serialize_str($value)
			}
		}

		impl<'de> Deserialize<'de> for $name {
			fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
				let text = String::deserialize(d)?;
				if text == $value {
					Ok($name)
				} else {
					Err(D::Error::custom(format!("expected kind {}", $value)))
				}
			}
		}
	};
}

fixed_tag!(DirectoryKind, "directory");
fixed_tag!(FileKind, "file");
fixed_tag!(ChunkListKind, "chunk_list");
fixed_tag!(RootKind, "root");
fixed_tag!(DeviceListKind, "device_list");

fn check_format(format: u32) -> Result<(), FormatError> {
	if format == SPEC_VERSION {
		Ok(())
	} else {
		Err(FormatError::InvalidRecord(format!("format {format}")))
	}
}

fn invalid(what: &str) -> FormatError {
	FormatError::InvalidRecord(what.into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryNode {
	pub format: u32,
	pub kind: DirectoryKind,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub entries: Option<Vec<DirEntry>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub pages: Option<Vec<ObjectName>>,
}

impl DirectoryNode {
	pub fn with_entries(entries: Vec<DirEntry>) -> Self {
		Self {
			format: SPEC_VERSION,
			kind: DirectoryKind,
			entries: Some(entries),
			pages: None,
		}
	}

	pub fn with_pages(pages: Vec<ObjectName>) -> Self {
		Self {
			format: SPEC_VERSION,
			kind: DirectoryKind,
			entries: None,
			pages: Some(pages),
		}
	}

	pub fn validate(&self) -> Result<(), FormatError> {
		check_format(self.format)?;
		match (&self.entries, &self.pages) {
			(Some(entries), None) => {
				if entries.len() > PAGE_ENTRIES {
					return Err(invalid("directory node holds too many entries"));
				}
				let sorted = entries
					.windows(2)
					.all(|w| w[0].name().as_bytes() < w[1].name().as_bytes());
				if !sorted {
					return Err(invalid("directory entries are not sorted and unique"));
				}
				entries.iter().try_for_each(|e| check_component(e.name()))
			}
			(None, Some(_)) => Ok(()),
			_ => Err(invalid(
				"directory node needs exactly one of entries and pages",
			)),
		}
	}
}

fn check_component(name: &str) -> Result<(), FormatError> {
	if name.is_empty() || name.contains('/') || !unicode_normalization::is_nfc(name) {
		return Err(invalid("entry name"));
	}
	Ok(())
}

/// Splits a directory's entries into pages of at most [`PAGE_ENTRIES`],
/// sorted bytewise by name. Each page becomes its own directory node.
pub fn paginate(mut entries: Vec<DirEntry>) -> Vec<Vec<DirEntry>> {
	entries.sort_by(|a, b| a.name().as_bytes().cmp(b.name().as_bytes()));
	entries
		.chunks(PAGE_ENTRIES)
		.map(<[DirEntry]>::to_vec)
		.collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum DirEntry {
	File {
		name: String,
		file_manifest: ObjectName,
		file_version_id: FileVersionId,
		size: u64,
		modified_at: Timestamp,
		mode: u32,
		pending: bool,
	},
	Directory {
		name: String,
		directory: ObjectName,
	},
	Symlink {
		name: String,
		target: String,
	},
	Tombstone {
		name: String,
		deleted_at: Timestamp,
		last_file_version_id: FileVersionId,
		last_file_manifest: ObjectName,
	},
}

impl DirEntry {
	pub fn name(&self) -> &str {
		match self {
			DirEntry::File { name, .. }
			| DirEntry::Directory { name, .. }
			| DirEntry::Symlink { name, .. }
			| DirEntry::Tombstone { name, .. } => name,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkState {
	Durable,
	Pending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkRef {
	pub name: ObjectName,
	pub size: u64,
	pub state: ChunkState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentRef {
	pub name: ObjectName,
	pub first_chunk: u64,
	pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Related {
	pub role: String,
	pub file_manifest: ObjectName,
	pub generated_by: String,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub media: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileManifest {
	pub format: u32,
	pub kind: FileKind,
	pub file_version_id: FileVersionId,
	pub previous_file_version_id: Option<FileVersionId>,
	pub created_at: Timestamp,
	pub author_device_id: DeviceId,
	pub size: u64,
	pub content_hash: ContentHash,
	pub candidate_hash: Option<CandidateHash>,
	pub chunking: Chunking,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub chunks: Option<Vec<ChunkRef>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub segments: Option<Vec<SegmentRef>>,
	pub pending_expires_at: Option<Timestamp>,
	pub related: Vec<Related>,
	pub metadata: Map<String, Value>,
}

impl FileManifest {
	/// Checks the fields one manifest can show on its own. Sizes inside
	/// segments are checked when the segments are read.
	pub fn validate(&self) -> Result<(), FormatError> {
		check_format(self.format)?;
		self.chunking.validate()?;
		match (&self.chunks, &self.segments) {
			(Some(chunks), None) => {
				if chunks.len() > PAGE_ENTRIES {
					return Err(invalid("too many chunks listed directly"));
				}
				check_chunk_sizes(chunks, &self.chunking, self.size)
			}
			(None, Some(segments)) => {
				let mut next = 0u64;
				for s in segments {
					if s.first_chunk != next || s.count == 0 || s.count as usize > PAGE_ENTRIES {
						return Err(invalid("segments"));
					}
					next += u64::from(s.count);
				}
				Ok(())
			}
			_ => Err(invalid("manifest needs exactly one of chunks and segments")),
		}
	}
}

fn check_chunk_sizes(
	chunks: &[ChunkRef],
	chunking: &Chunking,
	size: u64,
) -> Result<(), FormatError> {
	if chunks.iter().any(|c| c.size == 0) {
		return Err(invalid("zero-byte chunk"));
	}
	if chunks.iter().map(|c| c.size).sum::<u64>() != size {
		return Err(invalid("chunk sizes do not add up to the file size"));
	}
	if let Chunking::Fixed { size: fixed } = chunking {
		let short = chunks
			.iter()
			.rev()
			.skip(1)
			.any(|c| c.size != u64::from(*fixed));
		if short || chunks.last().is_some_and(|c| c.size > u64::from(*fixed)) {
			return Err(invalid("fixed chunk sizes"));
		}
	}
	Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkListSegment {
	pub format: u32,
	pub kind: ChunkListKind,
	pub first_chunk: u64,
	pub chunks: Vec<ChunkRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootRecord {
	pub format: u32,
	pub kind: RootKind,
	pub drive_id: DriveId,
	pub incarnation: Incarnation,
	pub version: Version,
	pub parent_version: Option<Version>,
	pub prior_root_hash: Option<ObjectName>,
	pub created_at: Timestamp,
	pub author_device_id: DeviceId,
	pub key_epoch: Epoch,
	pub authority_epoch: u64,
	/// Behind a feature flag until the owner decides who may advance it.
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub authority_holder: Option<DeviceId>,
	pub device_list_version: Version,
	pub device_list_hash: ObjectName,
	pub min_client_version: String,
	pub root: ObjectName,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub supersedes: Option<ObjectName>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub signature: Option<String>,
}

impl RootRecord {
	pub fn validate(&self) -> Result<(), FormatError> {
		check_format(self.format)?;
		let first = self.version == Version(1);
		if self.version.0 == 0
			|| first != self.prior_root_hash.is_none()
			|| first != self.parent_version.is_none()
		{
			return Err(invalid("root version and parent fields"));
		}
		Ok(())
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceRole {
	Lessee,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceEntry {
	pub device_id: DeviceId,
	#[serde(with = "crate::b64::array")]
	pub signing_public_key: [u8; 32],
	#[serde(with = "crate::b64::array")]
	pub wrapping_public_key: [u8; 32],
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub role: Option<DeviceRole>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub expires_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootBasis {
	pub version: Version,
	pub hash: ObjectName,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceList {
	pub format: u32,
	pub kind: DeviceListKind,
	pub drive_id: DriveId,
	pub incarnation: Incarnation,
	pub version: Version,
	pub parent_hash: Option<ObjectName>,
	pub created_at: Timestamp,
	pub author_device_id: DeviceId,
	pub devices: Vec<DeviceEntry>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub recovers: Option<Vec<ObjectName>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub repairs: Option<ObjectName>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub root_basis: Option<RootBasis>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub signature: Option<String>,
}

impl DeviceList {
	pub fn device(&self, id: &DeviceId) -> Option<&DeviceEntry> {
		self.devices.iter().find(|d| &d.device_id == id)
	}

	/// Checks the rules one version can show on its own: devices sorted and
	/// unique, no signing key under two ids, lessee fields paired, and
	/// `parent_hash` null exactly on version 1.
	pub fn validate(&self) -> Result<(), FormatError> {
		check_format(self.format)?;
		if self.version.0 == 0 || (self.version == Version(1)) != self.parent_hash.is_none() {
			return Err(invalid("device list version and parent_hash"));
		}
		if !self
			.devices
			.windows(2)
			.all(|w| w[0].device_id < w[1].device_id)
		{
			return Err(invalid("devices are not sorted and unique"));
		}
		let mut keys: Vec<_> = self.devices.iter().map(|d| d.signing_public_key).collect();
		keys.sort_unstable();
		if keys.windows(2).any(|w| w[0] == w[1]) {
			return Err(invalid("one signing key under two ids"));
		}
		if self
			.devices
			.iter()
			.any(|d| d.role.is_some() != d.expires_at.is_some())
		{
			return Err(invalid("role and expires_at must appear together"));
		}
		if self.recovers.as_ref().is_some_and(|r| r.len() < 2) {
			return Err(invalid("recovers names fewer than two tips"));
		}
		Ok(())
	}
}

/// A drive key of one epoch, wrapped to one device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrappedKey {
	pub device_id: DeviceId,
	pub incarnation: Incarnation,
	pub epoch: Epoch,
	#[serde(with = "crate::b64::vec")]
	pub wrapped_key: Vec<u8>,
	pub wrapped_by_device_id: DeviceId,
	#[serde(with = "crate::b64::vec")]
	pub signature: Vec<u8>,
}

/// One incarnation's keyring sealed under a recovery key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryBlob {
	pub recovery_key_id: String,
	pub incarnation: Incarnation,
	pub epochs: Vec<Epoch>,
	#[serde(with = "crate::b64::vec")]
	pub blob: Vec<u8>,
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::canonical::parse;

	fn file_entry(name: &str) -> DirEntry {
		DirEntry::File {
			name: name.into(),
			file_manifest: ObjectName::from_bytes([1; 32]),
			file_version_id: FileVersionId([2; 16]),
			size: 3,
			modified_at: Timestamp::parse("2026-11-24T07:59:00.000Z").unwrap(),
			mode: 420,
			pending: false,
		}
	}

	#[test]
	fn absent_fields_reject_null() {
		let mut entry = serde_json::json!({
			"device_id": "a",
			"signing_public_key": crate::b64::encode(&[1; 32]),
			"wrapping_public_key": crate::b64::encode(&[2; 32]),
		});
		assert!(parse::<DeviceEntry>(entry.to_string().as_bytes()).is_ok());
		entry["role"] = Value::Null;
		assert!(parse::<DeviceEntry>(entry.to_string().as_bytes()).is_err());
	}

	#[test]
	fn unknown_entry_kind_rejects_the_node() {
		let node = r#"{"format":1,"kind":"directory","entries":[{"kind":"subdrive","name":"x"}]}"#;
		assert!(parse::<DirectoryNode>(node.as_bytes()).is_err());
	}

	#[test]
	fn large_directory_paginates_sorted() {
		let entries: Vec<_> = (0..100_000u32)
			.rev()
			.map(|i| file_entry(&format!("f{i:06}")))
			.collect();
		let pages = paginate(entries);
		assert_eq!(pages.len(), 7);
		assert!(pages.iter().all(|p| p.len() <= PAGE_ENTRIES));
		let mut previous: Option<String> = None;
		for page in &pages {
			let node = DirectoryNode::with_entries(page.clone());
			node.validate().unwrap();
			let json = crate::canonical::canonicalize(&node).unwrap();
			assert_eq!(json.parse::<DirectoryNode>().unwrap(), node);
			let first = page[0].name().to_owned();
			if let Some(prev) = &previous {
				assert!(prev.as_bytes() < first.as_bytes());
			}
			previous = Some(page.last().unwrap().name().to_owned());
		}
	}

	#[test]
	fn decomposed_names_are_invalid() {
		assert!(DirectoryNode::with_entries(vec![file_entry("\u{e9}")])
			.validate()
			.is_ok());
		assert!(DirectoryNode::with_entries(vec![file_entry("e\u{301}")])
			.validate()
			.is_err());
	}

	#[test]
	fn unsorted_entries_are_invalid() {
		let node = DirectoryNode::with_entries(vec![file_entry("b"), file_entry("a")]);
		assert!(node.validate().is_err());
	}
}
