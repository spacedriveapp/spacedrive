//! # Commit
//!
//! A root or device list version becomes visible in three steps: its
//! children are already uploaded, the sealed record is stored under its own
//! name, then the head is replaced conditionally with the same bytes. The
//! named copy always lands before the head, so every head version can be
//! fetched by name later, which is what a `prior_root_hash` walk relies on.
//!
//! A root's AAD binds its version, and a plain bucket stores no plaintext
//! hint of it, so a reader of a head finds the version by trying numbers
//! from where it last was. [`find_root_version`] is that search.

use std::time::{Duration, SystemTime};

use bytes::Bytes;
use ed25519_dalek::SigningKey;

use sd_backup_format::{
	canonical::{canonicalize, parse},
	entropy::Entropy,
	ids::{DriveId, Incarnation, ObjectName, Version},
	keys::{derive, Keyring},
	model::RootRecord,
	object::{open_index, seal_index, IndexAad, SealedObject, DEFAULT_DECOMPRESSION_CAP},
	sign::sign_root,
	FormatError,
};

use crate::{
	error::{BackupError, Result},
	lease::Lease,
	store::{BackupStore, CommitContext, CommitOutcome, Head, HeadTag},
};

/// How long after its first upload a writer re-checks its objects before it
/// commits. Garbage collection never deletes anything younger than 24 hours,
/// so a commit inside this window cannot point at a collected object.
pub const VERIFY_AFTER: Duration = Duration::from_secs(23 * 60 * 60);

/// Stores a sealed record under its name, then moves `head` to it if the
/// head is still at `expected`. `None` means the head must not exist yet.
pub async fn commit_record(
	store: &dyn BackupStore,
	head: Head,
	sealed: &SealedObject,
	expected: Option<HeadTag>,
	ctx: CommitContext,
) -> Result<CommitOutcome> {
	let bytes = Bytes::from(sealed.bytes.clone());
	store.put_object(&sealed.name, bytes.clone()).await?;
	Ok(store.commit_head(head, bytes, expected, ctx).await?)
}

/// Signs a root record and seals it under the epoch it names.
pub fn seal_root(
	keyring: &Keyring,
	signer: &SigningKey,
	mut record: RootRecord,
	entropy: &mut dyn Entropy,
) -> Result<(RootRecord, SealedObject)> {
	record.validate()?;
	sign_root(signer, &mut record)?;
	let sub = derive(keyring.get(record.key_epoch)?);
	let json = canonicalize(&record)?;
	let sealed = seal_index(
		&sub,
		record.key_epoch,
		IndexAad::Root {
			drive: record.drive_id,
			incarnation: record.incarnation,
			version: record.version,
		},
		&json,
		entropy,
	);
	Ok((record, sealed))
}

/// Signs, seals and commits a root on top of the head tagged `expected`.
/// Returns the sealed record either way, so a writer that lost the race can
/// tell its own orphan copy apart from the winner.
pub async fn commit_root(
	store: &dyn BackupStore,
	keyring: &Keyring,
	signer: &SigningKey,
	record: RootRecord,
	expected: Option<HeadTag>,
	ctx: CommitContext,
	entropy: &mut (dyn Entropy + Send),
) -> Result<(CommitOutcome, RootRecord, SealedObject)> {
	let (record, sealed) = seal_root(keyring, signer, record, entropy)?;
	let outcome = commit_record(store, Head::Root, &sealed, expected, ctx).await?;
	Ok((outcome, record, sealed))
}

/// [`commit_root`] for a writer that holds a write lease.
///
/// The lease is checked after the named copy is stored and just before the
/// head write, so a slow upload or a sleep between the two cannot carry a
/// lapsed lease into the commit. A lapsed lease fails with
/// [`BackupError::LeaseLapsed`] and leaves the head alone; the caller fences
/// again and re-checks what it reuses.
#[allow(clippy::too_many_arguments)]
pub async fn commit_root_leased(
	store: &dyn BackupStore,
	keyring: &Keyring,
	signer: &SigningKey,
	record: RootRecord,
	expected: Option<HeadTag>,
	ctx: CommitContext,
	entropy: &mut (dyn Entropy + Send),
	lease: Option<&Lease>,
) -> Result<(CommitOutcome, RootRecord, SealedObject)> {
	let (record, sealed) = seal_root(keyring, signer, record, entropy)?;
	let bytes = Bytes::from(sealed.bytes.clone());
	store.put_object(&sealed.name, bytes.clone()).await?;
	if lease.is_some_and(|lease| !lease.intact()) {
		return Err(BackupError::LeaseLapsed);
	}
	let outcome = store.commit_head(Head::Root, bytes, expected, ctx).await?;
	Ok((outcome, record, sealed))
}

/// Opens a root object at a known position and checks that the body names
/// the same drive, incarnation and version. The signature is not checked
/// here; that needs the device list the root cites.
pub fn open_root_at(
	keyring: &Keyring,
	drive: DriveId,
	incarnation: Incarnation,
	name: &ObjectName,
	bytes: &[u8],
	version: Version,
) -> Result<RootRecord, FormatError> {
	let json = open_index(
		keyring,
		name,
		bytes,
		IndexAad::Root {
			drive,
			incarnation,
			version,
		},
		DEFAULT_DECOMPRESSION_CAP,
	)?;
	let record: RootRecord = parse(&json)?;
	record.validate()?;
	if record.drive_id != drive || record.incarnation != incarnation || record.version != version {
		return Err(FormatError::InvalidRecord(
			"root names another position".into(),
		));
	}
	Ok(record)
}

/// The object a root names as `prior_root_hash` and the version it opens
/// under.
///
/// An ordinary root's prior is its parent. A repair root's prior is the
/// invalid head it supersedes, which sits one version below it, while
/// `parent_version` names the last valid root further down. A walk over
/// stored roots follows these positions; a walk over verified history skips
/// the superseded ones.
pub fn prior_position(record: &RootRecord) -> Option<(ObjectName, Version)> {
	let prior = record.prior_root_hash?;
	if record.supersedes.is_some() {
		return Some((prior, Version(record.version.0.checked_sub(1)?)));
	}
	Some((prior, record.parent_version?))
}

/// Finds the version a head root opens under: `from` upward for `cap`
/// numbers, then downward from `from - 1` to 1. A number that does not open
/// is simply the wrong one, so only the final failure is reported.
pub fn find_root_version(
	keyring: &Keyring,
	drive: DriveId,
	incarnation: Incarnation,
	name: &ObjectName,
	bytes: &[u8],
	from: Version,
	cap: u32,
) -> Result<RootRecord, FormatError> {
	let start = from.0.max(1);
	let up = (start..start.saturating_add(cap)).map(Version);
	let down = (1..start).rev().take(cap as usize).map(Version);
	let mut last = FormatError::Decrypt;
	for version in up.chain(down) {
		match open_root_at(keyring, drive, incarnation, name, bytes, version) {
			Ok(record) => return Ok(record),
			Err(FormatError::Decrypt) => {}
			Err(e @ (FormatError::MissingEpoch(_) | FormatError::NameMismatch)) => return Err(e),
			Err(e) => last = e,
		}
	}
	Err(last)
}

/// The names in `names` the store no longer has. A writer whose first
/// upload is older than [`VERIFY_AFTER`] calls this before committing and
/// uploads the missing objects again.
pub async fn verify_before_commit(
	store: &dyn BackupStore,
	names: &[ObjectName],
) -> Result<Vec<ObjectName>> {
	let mut missing = Vec::new();
	for batch in names.chunks(1000) {
		let present = store.have_objects(batch).await?;
		missing.extend(
			batch
				.iter()
				.zip(present)
				.filter(|(_, present)| !present)
				.map(|(name, _)| *name),
		);
	}
	Ok(missing)
}

/// Whether a run that started uploading at `started` must re-verify its
/// objects before committing at `now`.
pub fn needs_verify(started: SystemTime, now: SystemTime) -> bool {
	now.duration_since(started)
		.is_ok_and(|elapsed| elapsed >= VERIFY_AFTER)
}
