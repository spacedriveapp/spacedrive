//! One file into the drive: hash it, cut and seal its chunks, upload the
//! ones the store lacks, then seal its manifest.
//!
//! A file is read twice. The first pass computes its Confirmed hash, so an
//! unchanged file or a copy of a file already in the drive costs no upload.
//! The second pass cuts and seals chunks and hashes again; if the hashes or
//! the file's stat differ between the passes, the file changed while it was
//! read and the result is thrown away.
//!
//! Versioning chunks and backup chunks are unrelated: local versions cut at
//! a 64 KiB average and are keyed by plaintext hash, backup chunks cut at
//! 1 MiB (or a fixed 8 MiB) and are named by ciphertext under a per-file
//! key. They cannot be shared, so the upload always reads file bytes.

use std::{
	io::{self, Read},
	sync::Arc,
};

use bytes::Bytes;
use chrono::{DateTime, SecondsFormat};
use serde_json::Map;
use tokio::sync::mpsc;

use sd_backup_format::{
	canonical::{canonicalize, parse},
	chunk::{cut, plan_chunking, seal_chunk},
	entropy::{random, OsEntropy},
	ids::{
		CandidateHash, ContentHash, DeviceId, DriveId, Epoch, FileVersionId, ObjectName, Timestamp,
	},
	keys::{derive, derive_file, FileKey, Keyring},
	model::{
		ChunkListKind, ChunkListSegment, ChunkRef, ChunkState, DirEntry, FileKind, FileManifest,
		SegmentRef, PAGE_ENTRIES,
	},
	object::{
		object_epoch, open_file_manifest, seal_chunk_list, seal_file_manifest,
		DEFAULT_DECOMPRESSION_CAP,
	},
	SPEC_VERSION,
};

use super::{
	source::{FileStat, SpaceSource, StatKind},
	state::{FileRow, PendingRow, State},
};
use crate::{
	drive::now,
	error::{BackupError, Result},
	store::BackupStore,
};

/// Sealed chunks a file may hold in memory while they upload.
const CHUNKS_IN_FLIGHT: usize = 4;

/// What a run counts as it uploads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counters {
	pub objects_put: u64,
	pub bytes_put: u64,
	pub chunks_reused: u64,
	pub files_uploaded: u64,
	pub files_by_reference: u64,
}

pub struct FileCtx<'a> {
	pub store: &'a dyn BackupStore,
	pub keyring: &'a Keyring,
	pub epoch: Epoch,
	pub drive: DriveId,
	pub device: &'a DeviceId,
	pub source: &'a Arc<dyn SpaceSource>,
	pub state: &'a State,
	/// Unix milliseconds now, from the run's clock.
	pub now_ms: i64,
}

/// The last version of a file this device knows, from local state or from
/// the manifest the base root points at.
#[derive(Clone)]
pub struct Prior {
	pub file_version_id: FileVersionId,
	pub file_key: FileKey,
	pub epoch: Epoch,
	pub confirmed_hash: ContentHash,
	pub manifest: ObjectName,
	pub size: u64,
}

impl From<&FileRow> for Prior {
	fn from(row: &FileRow) -> Self {
		Self {
			file_version_id: row.file_version_id,
			file_key: row.file_key.clone(),
			epoch: row.epoch,
			confirmed_hash: row.confirmed_hash,
			manifest: row.manifest,
			size: row.size,
		}
	}
}

pub enum FileOutcome {
	/// A new version: its directory entry and the state row to keep once
	/// the root that names it commits.
	Uploaded { entry: DirEntry, row: FileRow },
	/// The bytes equal the prior version; only the stat moved.
	Unchanged { row: FileRow },
	/// The file changed while it was read.
	Unstable,
	/// The file is gone.
	Vanished,
}

/// Reads a manifest the drive already has, for its key and hash.
pub async fn prior_from_manifest(ctx: &FileCtx<'_>, name: &ObjectName) -> Result<Prior> {
	let (manifest, file_key, epoch) = read_manifest(ctx, name).await?;
	Ok(Prior {
		file_version_id: manifest.file_version_id,
		file_key,
		epoch,
		confirmed_hash: manifest.content_hash,
		manifest: *name,
		size: manifest.size,
	})
}

async fn read_manifest(
	ctx: &FileCtx<'_>,
	name: &ObjectName,
) -> Result<(FileManifest, FileKey, Epoch)> {
	let bytes = ctx.store.get_object(name, None).await?;
	let epoch = object_epoch(&bytes)?;
	let (file_key, body) = open_file_manifest(
		ctx.keyring,
		&ctx.drive,
		name,
		&bytes,
		DEFAULT_DECOMPRESSION_CAP,
	)?;
	let manifest: FileManifest = parse(&body)?;
	manifest.validate()?;
	Ok((manifest, file_key, epoch))
}

pub fn timestamp_of(mtime_ns: i64) -> Timestamp {
	let at = DateTime::from_timestamp_nanos(mtime_ns.max(0));
	Timestamp::parse(&at.to_rfc3339_opts(SecondsFormat::Millis, true))
		.expect("chrono writes the format's timestamp spelling")
}

fn file_name(path: &str) -> String {
	path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// Hashes as a candidate hash does, from one sequential pass: the sampled
/// ranges of a large file are disjoint and in order.
struct CandidateStream {
	hasher: blake3::Hasher,
	ranges: Vec<(u64, u64)>,
	at: u64,
}

impl CandidateStream {
	fn new(size: u64) -> Self {
		const EDGE: u64 = 8 * 1024;
		const SAMPLE: u64 = 10 * 1024;
		let mut hasher = blake3::Hasher::new();
		hasher.update(&size.to_le_bytes());
		let ranges = if size <= sd_backup_format::hash::CANDIDATE_WHOLE_FILE_LIMIT {
			vec![(0, size)]
		} else {
			let jump = (size - EDGE * 2) / 4;
			let mut ranges = vec![(0, EDGE)];
			ranges.extend((0..4).map(|i| (EDGE + i * jump, EDGE + i * jump + SAMPLE)));
			ranges.push((size - EDGE, size));
			ranges
		};
		Self {
			hasher,
			ranges,
			at: 0,
		}
	}

	fn update(&mut self, bytes: &[u8]) {
		let start = self.at;
		let end = start + bytes.len() as u64;
		for &(a, b) in &self.ranges {
			let (lo, hi) = (a.max(start), b.min(end));
			if lo < hi {
				self.hasher
					.update(&bytes[(lo - start) as usize..(hi - start) as usize]);
			}
		}
		self.at = end;
	}

	fn finish(self, size: u64) -> Option<CandidateHash> {
		(size > 0).then(|| {
			let digest = self.hasher.finalize();
			CandidateHash(digest.as_bytes()[..8].try_into().expect("8 bytes"))
		})
	}
}

/// Both hashes of a file in one read.
fn hash_pass(
	mut reader: Box<dyn Read + Send>,
	size: u64,
) -> io::Result<(ContentHash, Option<CandidateHash>, u64)> {
	let mut confirmed = blake3::Hasher::new();
	let mut candidate = CandidateStream::new(size);
	let mut buf = vec![0u8; 1 << 20];
	let mut read = 0u64;
	loop {
		let n = reader.read(&mut buf)?;
		if n == 0 {
			break;
		}
		confirmed.update(&buf[..n]);
		candidate.update(&buf[..n]);
		read += n as u64;
	}
	Ok((
		ContentHash(*confirmed.finalize().as_bytes()),
		candidate.finish(size),
		read,
	))
}

fn stat_matches(a: &FileStat, b: &FileStat) -> bool {
	a.kind == b.kind && a.size == b.size && a.mtime_ns == b.mtime_ns
}

/// Uploads one regular file. `prior` is the version the drive or the
/// state knows for this path, if any.
pub async fn upload_file(
	ctx: &FileCtx<'_>,
	stat: &FileStat,
	prior: Option<&Prior>,
	counters: &mut Counters,
) -> Result<FileOutcome> {
	debug_assert_eq!(stat.kind, StatKind::File);
	let source = ctx.source.clone();
	let path = stat.path.clone();
	let size = stat.size;
	let hashed = tokio::task::spawn_blocking(move || -> io::Result<_> {
		hash_pass(source.open(&path)?, size)
	})
	.await
	.map_err(|e| BackupError::Source(e.to_string()))?;
	let (content_hash, candidate_hash, read) = match hashed {
		Ok(h) => h,
		Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FileOutcome::Vanished),
		Err(e) => return Err(e.into()),
	};
	let Some(after) = ctx.source.stat(&stat.path).await? else {
		return Ok(FileOutcome::Vanished);
	};
	if read != stat.size || !stat_matches(stat, &after) {
		return Ok(FileOutcome::Unstable);
	}

	let row_for = |file_version_id, file_key: FileKey, manifest, epoch| FileRow {
		path: stat.path.clone(),
		size: stat.size,
		mtime_ns: stat.mtime_ns,
		mode: stat.mode,
		confirmed_hash: content_hash,
		file_version_id,
		file_key,
		manifest,
		epoch,
	};

	if let Some(prior) = prior {
		if prior.confirmed_hash == content_hash && prior.size == stat.size {
			return Ok(FileOutcome::Unchanged {
				row: row_for(
					prior.file_version_id,
					prior.file_key.clone(),
					prior.manifest,
					prior.epoch,
				),
			});
		}
	}

	let file_version_id = FileVersionId(random(&mut OsEntropy));
	let previous = prior.map(|p| p.file_version_id);

	if let Some(same) = ctx.state.by_hash(&content_hash).await? {
		if same.epoch == ctx.epoch && same.size == stat.size {
			if let Ok((manifest, file_key, _)) = read_manifest(ctx, &same.manifest).await {
				let body = FileManifest {
					file_version_id,
					previous_file_version_id: previous,
					created_at: now(),
					author_device_id: ctx.device.clone(),
					candidate_hash,
					..manifest
				};
				let name = put_manifest(ctx, &file_key, &body, counters).await?;
				counters.files_by_reference += 1;
				return Ok(FileOutcome::Uploaded {
					entry: file_entry(stat, name, file_version_id),
					row: row_for(file_version_id, file_key, name, ctx.epoch),
				});
			}
		}
	}

	let resumed = ctx
		.state
		.pending(&stat.path)
		.await?
		.filter(|p| p.epoch == ctx.epoch && p.size == stat.size && p.mtime_ns == stat.mtime_ns);
	let (file_key, file_version_id) = match resumed {
		Some(p) => (p.file_key, p.file_version_id),
		None => {
			// A new version in the same epoch keeps the file key, so its
			// unchanged chunks keep their names; the first write after a
			// rotation gets a new key.
			let key = prior
				.filter(|p| p.epoch == ctx.epoch)
				.map(|p| p.file_key.clone())
				.unwrap_or_else(|| FileKey::from_bytes(random(&mut OsEntropy)));
			ctx.state
				.put_pending(
					&stat.path,
					&PendingRow {
						size: stat.size,
						mtime_ns: stat.mtime_ns,
						file_version_id,
						file_key: key.clone(),
						epoch: ctx.epoch,
					},
				)
				.await?;
			(key, file_version_id)
		}
	};

	let chunking = plan_chunking(stat.size);
	let (tx, mut rx) = mpsc::channel::<io::Result<(ObjectName, Vec<u8>, u64)>>(CHUNKS_IN_FLIGHT);
	let source = ctx.source.clone();
	let path = stat.path.clone();
	let key = file_key.clone();
	let producer = tokio::task::spawn_blocking(move || -> io::Result<ContentHash> {
		let sub = derive_file(&key);
		let mut hasher = blake3::Hasher::new();
		for chunk in cut(source.open(&path)?, &chunking) {
			let chunk = chunk?;
			hasher.update(&chunk);
			let sealed = seal_chunk(&sub, &chunk);
			if tx
				.blocking_send(Ok((sealed.name, sealed.bytes, chunk.len() as u64)))
				.is_err()
			{
				break;
			}
		}
		Ok(ContentHash(*hasher.finalize().as_bytes()))
	});

	let mut chunks = Vec::new();
	let mut batch: Vec<(ObjectName, Vec<u8>, u64)> = Vec::new();
	let mut failed = None;
	loop {
		let next = rx.recv().await;
		let done = next.is_none();
		match next {
			Some(Ok(item)) => batch.push(item),
			Some(Err(e)) => {
				failed = Some(e);
				break;
			}
			None => {}
		}
		if batch.len() >= CHUNKS_IN_FLIGHT || (done && !batch.is_empty()) {
			upload_batch(ctx, std::mem::take(&mut batch), &mut chunks, counters).await?;
		}
		if done {
			break;
		}
	}
	drop(rx);
	let rehash = producer
		.await
		.map_err(|e| BackupError::Source(e.to_string()))?;
	if let Some(e) = failed {
		return Err(e.into());
	}
	let rehash = match rehash {
		Ok(h) => h,
		Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FileOutcome::Vanished),
		Err(e) => return Err(e.into()),
	};
	let Some(after) = ctx.source.stat(&stat.path).await? else {
		return Ok(FileOutcome::Vanished);
	};
	if rehash != content_hash || !stat_matches(stat, &after) {
		return Ok(FileOutcome::Unstable);
	}

	let (chunks, segments) = if chunks.len() > PAGE_ENTRIES {
		let fsub = derive_file(&file_key);
		let mut segments = Vec::new();
		for (i, part) in chunks.chunks(PAGE_ENTRIES).enumerate() {
			let first = (i * PAGE_ENTRIES) as u64;
			let segment = ChunkListSegment {
				format: SPEC_VERSION,
				kind: ChunkListKind,
				first_chunk: first,
				chunks: part.to_vec(),
			};
			let sealed = seal_chunk_list(&fsub, &canonicalize(&segment)?, &mut OsEntropy);
			put(ctx, sealed.name, sealed.bytes, counters).await?;
			segments.push(SegmentRef {
				name: sealed.name,
				first_chunk: first,
				count: part.len() as u32,
			});
		}
		(None, Some(segments))
	} else {
		(Some(chunks), None)
	};
	let body = FileManifest {
		format: SPEC_VERSION,
		kind: FileKind,
		file_version_id,
		previous_file_version_id: previous,
		created_at: now(),
		author_device_id: ctx.device.clone(),
		size: stat.size,
		content_hash,
		candidate_hash,
		chunking,
		chunks,
		segments,
		pending_expires_at: None,
		related: Vec::new(),
		metadata: Map::new(),
	};
	let name = put_manifest(ctx, &file_key, &body, counters).await?;
	counters.files_uploaded += 1;
	Ok(FileOutcome::Uploaded {
		entry: file_entry(stat, name, file_version_id),
		row: row_for(file_version_id, file_key, name, ctx.epoch),
	})
}

async fn upload_batch(
	ctx: &FileCtx<'_>,
	batch: Vec<(ObjectName, Vec<u8>, u64)>,
	chunks: &mut Vec<ChunkRef>,
	counters: &mut Counters,
) -> Result<()> {
	let names: Vec<ObjectName> = batch.iter().map(|(n, _, _)| *n).collect();
	let present = ctx.store.have_objects(&names).await?;
	for ((name, bytes, size), present) in batch.into_iter().zip(present) {
		if present {
			counters.chunks_reused += 1;
		} else {
			put(ctx, name, bytes, counters).await?;
		}
		chunks.push(ChunkRef {
			name,
			size,
			state: ChunkState::Durable,
		});
	}
	Ok(())
}

async fn put(
	ctx: &FileCtx<'_>,
	name: ObjectName,
	bytes: Vec<u8>,
	counters: &mut Counters,
) -> Result<()> {
	counters.bytes_put += bytes.len() as u64;
	counters.objects_put += 1;
	ctx.store.put_object(&name, Bytes::from(bytes)).await?;
	ctx.state.note_uploads(&[name], ctx.now_ms).await
}

async fn put_manifest(
	ctx: &FileCtx<'_>,
	file_key: &FileKey,
	body: &FileManifest,
	counters: &mut Counters,
) -> Result<ObjectName> {
	body.validate()?;
	if body
		.chunks
		.iter()
		.flatten()
		.any(|c| c.state != ChunkState::Durable)
	{
		return Err(BackupError::PendingUnsupported);
	}
	let sub = derive(ctx.keyring.get(ctx.epoch)?);
	let sealed = seal_file_manifest(
		&sub,
		ctx.epoch,
		&ctx.drive,
		file_key,
		&canonicalize(body)?,
		&mut OsEntropy,
	);
	put(ctx, sealed.name, sealed.bytes, counters).await?;
	Ok(sealed.name)
}

pub(crate) fn file_entry(
	stat: &FileStat,
	manifest: ObjectName,
	file_version_id: FileVersionId,
) -> DirEntry {
	DirEntry::File {
		name: file_name(&stat.path),
		file_manifest: manifest,
		file_version_id,
		size: stat.size,
		modified_at: timestamp_of(stat.mtime_ns),
		mode: stat.mode,
		pending: false,
	}
}

/// Stores bytes held in memory as a new file under a fresh file key, for
/// callers that are not reading a space: the worktree snapshot adapter.
/// Returns the file entry named `name` and the manifest's name.
#[allow(clippy::too_many_arguments)]
pub async fn upload_bytes(
	store: &dyn BackupStore,
	keyring: &Keyring,
	epoch: Epoch,
	drive: DriveId,
	device: &DeviceId,
	name: &str,
	bytes: &[u8],
	counters: &mut Counters,
) -> Result<(DirEntry, ObjectName)> {
	let file_key = FileKey::from_bytes(random(&mut OsEntropy));
	let fsub = derive_file(&file_key);
	let size = bytes.len() as u64;
	let chunking = plan_chunking(size);
	let mut chunks = Vec::new();
	let mut sealed = Vec::new();
	for chunk in cut(io::Cursor::new(bytes), &chunking) {
		let chunk = chunk?;
		let object = seal_chunk(&fsub, &chunk);
		sealed.push((object.name, object.bytes, chunk.len() as u64));
	}
	for batch in sealed.chunks(64) {
		let names: Vec<ObjectName> = batch.iter().map(|(n, _, _)| *n).collect();
		let present = store.have_objects(&names).await?;
		for ((object, body, len), present) in batch.iter().zip(present) {
			if present {
				counters.chunks_reused += 1;
			} else {
				counters.objects_put += 1;
				counters.bytes_put += body.len() as u64;
				store.put_object(object, Bytes::from(body.clone())).await?;
			}
			chunks.push(ChunkRef {
				name: *object,
				size: *len,
				state: ChunkState::Durable,
			});
		}
	}
	if chunks.len() > PAGE_ENTRIES {
		return Err(BackupError::Source(
			"object too large for one manifest".into(),
		));
	}
	let candidate_hash = {
		let mut stream = CandidateStream::new(size);
		stream.update(bytes);
		stream.finish(size)
	};
	let file_version_id = FileVersionId(random(&mut OsEntropy));
	let body = FileManifest {
		format: SPEC_VERSION,
		kind: FileKind,
		file_version_id,
		previous_file_version_id: None,
		created_at: now(),
		author_device_id: device.clone(),
		size,
		content_hash: ContentHash(*blake3::hash(bytes).as_bytes()),
		candidate_hash,
		chunking,
		chunks: Some(chunks),
		segments: None,
		pending_expires_at: None,
		related: Vec::new(),
		metadata: Map::new(),
	};
	body.validate()?;
	let sub = derive(keyring.get(epoch)?);
	let manifest = seal_file_manifest(
		&sub,
		epoch,
		&drive,
		&file_key,
		&canonicalize(&body)?,
		&mut OsEntropy,
	);
	counters.objects_put += 1;
	counters.bytes_put += manifest.bytes.len() as u64;
	store
		.put_object(&manifest.name, Bytes::from(manifest.bytes))
		.await?;
	let entry = DirEntry::File {
		name: name.to_owned(),
		file_manifest: manifest.name,
		file_version_id,
		size,
		modified_at: now(),
		mode: 0o600,
		pending: false,
	};
	Ok((entry, manifest.name))
}

/// Reads a whole file back by its manifest and checks it against the
/// manifest's Confirmed hash.
pub async fn read_file(
	store: &dyn BackupStore,
	keyring: &Keyring,
	drive: DriveId,
	manifest: &ObjectName,
) -> Result<Vec<u8>> {
	let bytes = store.get_object(manifest, None).await?;
	let (file_key, body) =
		open_file_manifest(keyring, &drive, manifest, &bytes, DEFAULT_DECOMPRESSION_CAP)?;
	let body: FileManifest = parse(&body)?;
	body.validate()?;
	let fsub = derive_file(&file_key);
	let mut refs = body.chunks.clone().unwrap_or_default();
	for segment in body.segments.iter().flatten() {
		let raw = store.get_object(&segment.name, None).await?;
		let json = sd_backup_format::object::open_chunk_list(
			&fsub,
			&segment.name,
			&raw,
			DEFAULT_DECOMPRESSION_CAP,
		)?;
		let list: ChunkListSegment = parse(&json)?;
		refs.extend(list.chunks);
	}
	let mut out = Vec::with_capacity(body.size as usize);
	for chunk in refs {
		let raw = store.get_object(&chunk.name, None).await?;
		out.extend(sd_backup_format::chunk::open_chunk(
			&fsub,
			&chunk.name,
			&raw,
		)?);
	}
	if out.len() as u64 != body.size || blake3::hash(&out).as_bytes() != &body.content_hash.0 {
		return Err(BackupError::BadHead(
			"a file does not match its manifest".into(),
		));
	}
	Ok(out)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn candidate_stream_matches_the_format_crate() {
		for size in [0u64, 1, 4096, 102_400, 102_401, 300_000, 1_234_567] {
			let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
			let expected =
				sd_backup_format::hash::candidate_hash(io::Cursor::new(&data), size).unwrap();
			let mut stream = CandidateStream::new(size);
			for piece in data.chunks(7_777) {
				stream.update(piece);
			}
			assert_eq!(stream.finish(size), expected, "size {size}");
		}
	}
}
