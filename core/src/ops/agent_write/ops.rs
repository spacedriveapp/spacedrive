//! The four writes and the stat that feeds their preconditions.
//!
//! Every write takes one process-wide lock from its grant check to its
//! journal row, so two agents on this daemon cannot interleave a check with
//! a commit. Writers outside Spacedrive are not stopped by it; they are
//! caught by checking the target again just before the rename.

use std::{
	io::{Seek, SeekFrom, Write},
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc,
	},
};

use base64::Engine;
use futures::future::BoxFuture;
use tokio::sync::{Mutex, MutexGuard};
use tracing::{info, warn};
use uuid::Uuid;

use super::{
	bucket::{self, Bucket},
	conflict::conflict_name,
	state::{self, check, stale},
	ContentEncoding, DeleteInput, MakeDirInput, MoveInput, PathKind, PathState, Precondition,
	SetModeInput, StatInput, WriteError, WriteFileInput, WriteOutcome, MAX_WRITE_BYTES,
};
use crate::{
	context::CoreContext,
	infra::{
		api::Caller,
		job::{
			journal::{Attributes, Effect, Subject},
			types::JobId,
		},
	},
	ops::{
		files::{attributes_action::fs as attributes, trash},
		grants::{
			authorize, bucket::BucketUrl, protect::Protection, scope, Access, GrantCap, GrantError,
			GrantScope,
		},
		spaces::events::{self as space_events, Attribution, Origin},
	},
	service::network::protocol::{
		peer_paths,
		staged_receive::{rename_exclusive, rename_noreplace, StagedReceive, JOURNAL_DIR},
	},
};

static WRITES: Mutex<()> = Mutex::const_new(());

/// One agent write's turn: the process-wide write lock, and the flag that
/// cancels the write while nothing has changed yet.
///
/// A surface that gives up on a call, as the agent endpoint does on a
/// timeout or a revoked grant, sets the flag. Hashing stops, and the write
/// refuses at its first change. Once it has changed something it runs to its
/// commit or rollback and its journal row, so the surface runs it as its own
/// task and waits for the turn before spawning it.
pub struct WriteTurn {
	_one_writer: MutexGuard<'static, ()>,
	cancel: Arc<AtomicBool>,
}

impl WriteTurn {
	/// Wait for the write lock. Dropping the future while it waits leaves the
	/// queue.
	pub async fn take(cancel: Arc<AtomicBool>) -> Self {
		Self {
			_one_writer: WRITES.lock().await,
			cancel,
		}
	}

	async fn own() -> Self {
		Self::take(Arc::new(AtomicBool::new(false))).await
	}

	/// The flag a surface sets when it gives up on the call.
	pub(super) fn cancel(&self) -> &AtomicBool {
		&self.cancel
	}

	/// Refuse if the caller gave up. Called just before a write's first change.
	pub(super) fn proceed(&self) -> Result<(), WriteError> {
		if self.cancel.load(Ordering::Relaxed) {
			return Err(WriteError::Cancelled);
		}
		Ok(())
	}
}

/// A path's state: the values a precondition names.
pub async fn stat(context: &CoreContext, input: StatInput) -> Result<PathState, WriteError> {
	let access = Access::new(&input.token, "agent.stat", &input.path, GrantCap::Read);
	let scope = authorize(context, &access).await?.scope;
	if let Some(bucket) = Bucket::of(context, &scope).await? {
		return bucket::state(&bucket, &AtomicBool::new(false)).await;
	}
	if Caller::current().peer().is_some() && !peer_paths::may_open(context, &scope.path).await {
		return Err(GrantError::Protected(scope.relative.display().to_string()).into());
	}
	Ok(state::read(context, &scope.root, &scope.path).await?.0)
}

/// Write a whole file, or a byte range of an existing one.
///
/// Without `expect` this is a create: it never replaces anything, and a
/// taken name sends the file to a conflict name beside it. With `expect`
/// the file must exist and match, and its previous bytes go to the trash.
pub async fn write_file(
	context: &CoreContext,
	input: WriteFileInput,
) -> Result<WriteOutcome, WriteError> {
	write_file_in(context, input, WriteTurn::own().await).await
}

/// [`write_file`] in a turn the caller already holds.
pub async fn write_file_in(
	context: &CoreContext,
	input: WriteFileInput,
	turn: WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	let bytes = match input.encoding.unwrap_or_default() {
		ContentEncoding::Utf8 => input.content.into_bytes(),
		ContentEncoding::Base64 => base64::engine::general_purpose::STANDARD
			.decode(input.content.as_bytes())
			.map_err(|e| WriteError::Invalid(format!("content is not base64: {e}")))?,
	};
	if bytes.len() > MAX_WRITE_BYTES {
		return Err(WriteError::Invalid(format!(
			"one write carries at most {} MiB",
			MAX_WRITE_BYTES / (1024 * 1024)
		)));
	}
	if input.offset.is_some() && input.expect.is_none() {
		return Err(WriteError::Invalid(
			"a byte-range write changes an existing file; name what you read in expect".to_string(),
		));
	}
	if input.exclusive && input.expect.is_some() {
		return Err(WriteError::Invalid(
			"an exclusive create makes a new file; it cannot also name what you read".to_string(),
		));
	}

	let scope = writable(context, &input.token, "agent.write_file", &input.path).await?;
	if let Some(bucket) = Bucket::of(context, &scope).await? {
		let outcome = bucket::write_file(
			bucket,
			bytes,
			input.offset,
			input.expect,
			input.exclusive,
			&turn,
		)
		.await;
		relist(context, scope.library_id, &scope.path).await;
		return outcome;
	}
	let fill = Fill::Bytes {
		bytes,
		offset: input.offset,
	};
	let expect = match (&input.expect, input.exclusive) {
		(Some(expect), _) => Expect::Matches(expect),
		(None, true) => Expect::Absent,
		(None, false) => Expect::Create,
	};
	write_scoped(context, &scope, agent(&scope), fill, expect, &turn).await
}

/// What a write expects at its path.
enum Expect<'a> {
	/// A create that keeps a taken name and lands beside it.
	Create,
	/// A create that refuses a taken name.
	Absent,
	/// A change to the file the precondition names.
	Matches(&'a Precondition),
}

/// Where a write's new bytes come from.
pub enum Fill {
	/// Bytes the request carried, laid over a copy of the file from
	/// `offset` when one is given.
	Bytes { bytes: Vec<u8>, offset: Option<u64> },
	/// Bytes written into the staged file by the closure, such as a stored
	/// version of the file. It is given the staged file's path.
	With(Box<dyn FnOnce(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send>),
}

impl Fill {
	fn offset(&self) -> Option<u64> {
		match self {
			Self::Bytes { offset, .. } => *offset,
			Self::With(_) => None,
		}
	}
}

/// Write bytes back to a path as `who`, for a restore. A file at the path is
/// replaced and its bytes go to the trash; a missing path is created, and a
/// name taken meanwhile sends the bytes to a conflict name beside it. The
/// write is refused if the file changes between this check and the commit,
/// and it is journaled, so `files.undo` reverses it like any other write.
///
/// The caller resolved `scope`: through `authorize` for an agent, so its
/// protected names hold, or from a space's own folder for a person.
pub async fn restore_in(
	context: &CoreContext,
	scope: &GrantScope,
	who: Attribution,
	fill: Fill,
	turn: WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	if scope.relative.as_os_str().is_empty() {
		return Err(WriteError::Invalid("name a file to restore".to_string()));
	}
	let (current, _) =
		state::read_until(context, &scope.root, &scope.path, turn.cancel.clone()).await?;
	let expect = match current.kind {
		_ if !current.exists() => None,
		Some(PathKind::File) => Some(Precondition {
			revision: None,
			content_hash: Some(
				current
					.content_hash
					.clone()
					.ok_or_else(|| WriteError::Placeholder(current.path.clone()))?,
			),
		}),
		_ => {
			return Err(WriteError::Invalid(format!(
				"{} is not a regular file",
				current.path
			)))
		}
	};
	let expect = match &expect {
		Some(expect) => Expect::Matches(expect),
		None => Expect::Create,
	};
	write_scoped(context, scope, who, fill, expect, &turn).await
}

/// Create a file at a path the caller resolved, as `who`. It never replaces
/// anything: a taken name sends the bytes to a conflict name beside it.
///
/// The turn is borrowed so the caller can record what depends on the write,
/// such as where copied bytes came from, before another write lands.
pub async fn create_in(
	context: &CoreContext,
	scope: &GrantScope,
	who: Attribution,
	fill: Fill,
	turn: &WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	if scope.relative.as_os_str().is_empty() {
		return Err(WriteError::Invalid("name a file to create".to_string()));
	}
	write_scoped(context, scope, who, fill, Expect::Create, turn).await
}

/// The attribution of a write made through a grant.
fn agent(scope: &GrantScope) -> Attribution {
	Attribution {
		origin: Origin::AgentWrite,
		actor: scope.actor_id,
		grant: Some(scope.grant_id),
		undo: None,
		library: Some(scope.library_id),
	}
}

/// A whole-file write, or a byte range of an existing file, into a path the
/// caller already resolved.
async fn write_scoped(
	context: &CoreContext,
	scope: &GrantScope,
	who: Attribution,
	fill: Fill,
	expect: Expect<'_>,
	turn: &WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	let (current, metadata) =
		state::read_until(context, &scope.root, &scope.path, turn.cancel.clone()).await?;
	let id = Uuid::now_v7();
	let mut effects = Vec::new();

	let (landed, conflict) = match expect {
		Expect::Absent => {
			if current.exists() {
				return Err(WriteError::Exists(current.path));
			}
			turn.proceed()?;
			let parents = make_parents(&scope.root, &scope.path).await?;
			let mut staged = stage(context, &scope.path).await?;
			fill_partial(staged.path(), fill, None).await?;
			still_inside(&scope).await?;
			space_events::claim(&[&scope.path]);
			match staged.commit_new(&scope.path).await {
				Ok(()) => {}
				Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
					// Something took the name after the check. The parents this
					// write made are empty, so they go too and nothing is left.
					remove_made(&parents).await;
					return Err(WriteError::Exists(current.path));
				}
				Err(e) => return Err(WriteError::Io(format!("commit: {e}"))),
			}
			effects.extend(parents);
			let meta = std::fs::symlink_metadata(&scope.path).ok();
			effects.push(Effect::created(scope.path.clone(), meta.as_ref()));
			(scope.path.clone(), false)
		}
		Expect::Create => {
			let wanted = if current.exists() {
				conflict_name(&scope.path, false)
			} else {
				scope.path.clone()
			};
			turn.proceed()?;
			effects.extend(make_parents(&scope.root, &wanted).await?);
			let mut staged = stage(context, &wanted).await?;
			fill_partial(staged.path(), fill, None).await?;
			still_inside(&scope).await?;
			let landed = commit(&mut staged, wanted).await?;
			let conflict = landed != scope.path;
			let meta = std::fs::symlink_metadata(&landed).ok();
			effects.push(Effect::created(landed.clone(), meta.as_ref()));
			(landed, conflict)
		}
		Expect::Matches(expect) => {
			check(expect, &current)?;
			match current.kind {
				Some(PathKind::File) => {}
				_ => {
					return Err(WriteError::Invalid(format!(
						"{} is not a regular file",
						current.path
					)))
				}
			}
			let metadata = metadata.ok_or_else(|| stale(current.clone()))?;
			if let Some(offset) = fill.offset() {
				if current.content_hash.is_none() {
					return Err(WriteError::Placeholder(current.path));
				}
				if offset > metadata.len() {
					return Err(WriteError::Invalid(format!(
						"offset {offset} is past the end of {} ({} bytes)",
						current.path,
						metadata.len()
					)));
				}
			}
			let subject = Subject::of(&metadata);
			let mut staged = stage(context, &scope.path).await?;
			let base = fill.offset().map(|offset| (scope.path.clone(), offset));
			fill_partial(staged.path(), fill, base).await?;

			if !subject.still_holds(&scope.path).await {
				return Err(stale(
					state::read(context, &scope.root, &scope.path).await?.0,
				));
			}
			still_inside(&scope).await?;
			turn.proceed()?;
			space_events::claim(&[&scope.path]);
			let previous = trash::trash(&scope.path, Some(&context.volume_manager), JobId(id))
				.await
				.map_err(|e| WriteError::Io(format!("set the previous bytes aside: {e}")))?;
			let landed = match commit(&mut staged, scope.path.clone()).await {
				Ok(landed) => landed,
				Err(error) => {
					// Nothing new landed, so the previous bytes go back where they were.
					if let Some(previous) = &previous {
						if let Err(restore) = trash::restore(previous, &scope.path).await {
							warn!(path = %current.path, error = %restore, "could not put back the bytes a failed agent write set aside");
						}
					}
					return Err(error);
				}
			};
			// The mode is applied after the rename, so a read-only original never
			// makes the staged file unwritable before it is flushed.
			let _ = tokio::fs::set_permissions(&landed, metadata.permissions()).await;
			let meta = std::fs::symlink_metadata(&landed).ok();
			if landed == scope.path {
				effects.push(Effect::replaced(landed.clone(), previous, meta.as_ref()));
				(landed, false)
			} else {
				// Something took the name between setting the old bytes aside
				// and the rename; it is kept, and so are both of ours.
				effects.push(Effect::trashed(
					scope.path.clone(),
					previous,
					Some(&metadata),
				));
				effects.push(Effect::created(landed.clone(), meta.as_ref()));
				(landed, true)
			}
		}
	};

	let before = current.content_hash.clone();
	finish(context, scope, who, id, effects, &landed, conflict, before).await
}

/// Create a directory and any missing parents.
///
/// A directory already at the path is the answer, unchanged. Anything else
/// at the path is kept, and the directory is made under a conflict name.
pub async fn make_dir(
	context: &CoreContext,
	input: MakeDirInput,
) -> Result<WriteOutcome, WriteError> {
	make_dir_in(context, input, WriteTurn::own().await).await
}

/// [`make_dir`] in a turn the caller already holds.
pub async fn make_dir_in(
	context: &CoreContext,
	input: MakeDirInput,
	turn: WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	let scope = writable(context, &input.token, "agent.make_dir", &input.path).await?;
	if let Some(bucket) = Bucket::of(context, &scope).await? {
		let outcome = bucket::make_dir(bucket, &turn).await;
		relist(context, scope.library_id, &scope.path).await;
		return outcome;
	}
	let (current, _) =
		state::read_until(context, &scope.root, &scope.path, turn.cancel.clone()).await?;
	let id = Uuid::now_v7();
	if current.kind == Some(PathKind::Directory) {
		return finish(
			context,
			&scope,
			agent(&scope),
			id,
			Vec::new(),
			&scope.path,
			false,
			None,
		)
		.await;
	}
	let mut wanted = if current.exists() {
		conflict_name(&scope.path, true)
	} else {
		scope.path.clone()
	};
	turn.proceed()?;
	let mut effects = make_parents(&scope.root, &wanted).await?;
	still_inside(&scope).await?;
	loop {
		space_events::claim(&[&wanted]);
		match tokio::fs::create_dir(&wanted).await {
			Ok(()) => break,
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
				wanted = conflict_name(&scope.path, true);
			}
			Err(e) => return Err(WriteError::Io(format!("create directory: {e}"))),
		}
	}
	let meta = std::fs::symlink_metadata(&wanted).ok();
	effects.push(Effect::created(wanted.clone(), meta.as_ref()));
	let conflict = wanted != scope.path;
	finish(
		context,
		&scope,
		agent(&scope),
		id,
		effects,
		&wanted,
		conflict,
		None,
	)
	.await
}

/// Move or rename a path within the grant, on one volume.
///
/// `expect` is checked against `from`. A taken `to` is kept, and the item
/// lands under a conflict name beside it, unless `replace` names what was
/// read at `to`: then a file there that still matches goes to the trash and
/// the item takes its name, as rename(2) does. Only a file replaces a file.
pub async fn move_path(
	context: &CoreContext,
	input: MoveInput,
) -> Result<WriteOutcome, WriteError> {
	move_path_in(context, input, WriteTurn::own().await).await
}

/// [`move_path`] in a turn the caller already holds.
pub async fn move_path_in(
	context: &CoreContext,
	input: MoveInput,
	turn: WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	let from = writable(context, &input.token, "agent.move", &input.from).await?;
	let to = writable(context, &input.token, "agent.move", &input.to).await?;
	if input.exclusive && input.replace.is_some() {
		return Err(WriteError::Invalid(
			"an exclusive move never replaces; drop replace or exclusive".to_string(),
		));
	}
	if let Some(source) = Bucket::of(context, &from).await? {
		let Some(target) = Bucket::of(context, &to).await? else {
			return Err(WriteError::Invalid(
				"agents move within one volume; this move crosses volumes".to_string(),
			));
		};
		let outcome = bucket::move_path(
			context,
			from.library_id,
			from.grant_id,
			source,
			target,
			input.expect,
			input.replace,
			input.exclusive,
			&turn,
		)
		.await;
		relist(context, from.library_id, &from.path).await;
		relist(context, to.library_id, &to.path).await;
		return outcome;
	}
	let (current, metadata) =
		state::read_until(context, &from.root, &from.path, turn.cancel.clone()).await?;
	check(&input.expect, &current)?;
	let metadata = metadata.ok_or_else(|| stale(current.clone()))?;
	if to.path.starts_with(&from.path) {
		return Err(WriteError::Invalid(format!(
			"{} cannot move inside itself",
			current.path
		)));
	}
	let is_dir = metadata.is_dir();
	let id = Uuid::now_v7();
	let replacing = match &input.replace {
		Some(replace) => {
			let (target, target_meta) =
				state::read_until(context, &to.root, &to.path, turn.cancel.clone()).await?;
			check(replace, &target)?;
			if is_dir || target.kind != Some(PathKind::File) {
				return Err(WriteError::Invalid(format!(
					"only a file replaces a file; {} cannot replace {}",
					current.path, target.path
				)));
			}
			let target_meta = target_meta.ok_or_else(|| stale(target.clone()))?;
			unchanged(context, &to, &target, &target_meta, &turn).await?;
			Some(target_meta)
		}
		None => None,
	};
	let taken = std::fs::symlink_metadata(&to.path).is_ok();
	if input.exclusive && taken {
		return Err(WriteError::Exists(state::shown(&to.root, &to.path)));
	}
	let mut wanted = if replacing.is_none() && taken {
		conflict_name(&to.path, is_dir)
	} else {
		to.path.clone()
	};
	unchanged(context, &from, &current, &metadata, &turn).await?;
	if is_dir {
		no_protected_descendant(context, &from, Some(&wanted), &turn).await?;
	}
	turn.proceed()?;
	let mut effects = make_parents(&to.root, &wanted).await?;
	still_inside(&from).await?;
	still_inside(&to).await?;
	let mut set_aside = None;
	if let Some(target_meta) = &replacing {
		space_events::claim(&[&to.path]);
		let previous = trash::trash(&to.path, Some(&context.volume_manager), JobId(id))
			.await
			.map_err(|e| WriteError::Io(format!("set the replaced file aside: {e}")))?;
		effects.push(Effect::trashed(
			to.path.clone(),
			previous.clone(),
			Some(target_meta),
		));
		set_aside = Some(previous);
	}
	loop {
		let (source, target) = (from.path.clone(), wanted.clone());
		space_events::claim(&[&source, &target]);
		// An exclusive move must not fall back to checking and then renaming,
		// which could replace a name taken in between.
		let exclusive = input.exclusive;
		let renamed = tokio::task::spawn_blocking(move || {
			if exclusive {
				rename_exclusive(&source, &target)
			} else {
				rename_noreplace(&source, &target)
			}
		})
		.await
		.unwrap_or_else(|e| Err(std::io::Error::other(e)));
		match renamed {
			Ok(()) => break,
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && input.exclusive => {
				// Something took the name after the check. Nothing moved, and
				// the parents this move made are empty, so they go too.
				remove_made(&effects).await;
				return Err(WriteError::Exists(state::shown(&to.root, &to.path)));
			}
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
				wanted = conflict_name(&to.path, is_dir);
			}
			Err(e) => {
				// Nothing moved, so the replaced file goes back where it was.
				if let Some(Some(previous)) = &set_aside {
					if let Err(restore) = trash::restore(previous, &to.path).await {
						warn!(path = %to.path.display(), error = %restore, "could not put back a file a failed move set aside");
					}
				}
				if e.kind() == std::io::ErrorKind::CrossesDevices {
					return Err(WriteError::Invalid(
						"agents move within one volume; this move crosses volumes".to_string(),
					));
				}
				return Err(WriteError::Io(format!("move: {e}")));
			}
		}
	}
	let meta = std::fs::symlink_metadata(&wanted).ok();
	effects.push(Effect::moved(
		from.path.clone(),
		wanted.clone(),
		meta.as_ref(),
	));
	let conflict = wanted != to.path;
	let before = current.content_hash.clone();
	let mut outcome = finish(
		context,
		&to,
		agent(&to),
		id,
		effects,
		&wanted,
		conflict,
		before,
	)
	.await?;
	outcome.requested = state::shown(&to.root, &to.path);
	Ok(outcome)
}

/// Move a path to the trash.
///
/// The platform's trash where the volume has one, otherwise a Spacedrive
/// trash at the volume's root. Nothing is ever removed for good.
pub async fn delete(context: &CoreContext, input: DeleteInput) -> Result<WriteOutcome, WriteError> {
	delete_in(context, input, WriteTurn::own().await).await
}

/// [`delete`] in a turn the caller already holds.
pub async fn delete_in(
	context: &CoreContext,
	input: DeleteInput,
	turn: WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	let scope = writable(context, &input.token, "agent.delete", &input.path).await?;
	if let Some(target) = Bucket::of(context, &scope).await? {
		let outcome = bucket::delete(
			context,
			scope.library_id,
			scope.grant_id,
			target,
			input.expect,
			&turn,
		)
		.await;
		relist(context, scope.library_id, &scope.path).await;
		return outcome;
	}
	let (current, metadata) =
		state::read_until(context, &scope.root, &scope.path, turn.cancel.clone()).await?;
	check(&input.expect, &current)?;
	let metadata = metadata.ok_or_else(|| stale(current.clone()))?;
	unchanged(context, &scope, &current, &metadata, &turn).await?;
	if metadata.is_dir() {
		no_protected_descendant(context, &scope, None, &turn).await?;
	}
	still_inside(&scope).await?;
	let id = Uuid::now_v7();
	turn.proceed()?;
	space_events::claim(&[&scope.path]);
	let location = trash::trash(&scope.path, Some(&context.volume_manager), JobId(id))
		.await
		.map_err(|e| WriteError::Io(format!("trash: {e}")))?;
	let effects = vec![Effect::trashed(
		scope.path.clone(),
		location,
		Some(&metadata),
	)];
	let before = current.content_hash.clone();
	finish(
		context,
		&scope,
		agent(&scope),
		id,
		effects,
		&scope.path,
		false,
		before,
	)
	.await
}

/// Set the permission bits of a file or directory, as chmod(2) does.
///
/// Tools that run inside a mount, git and build scripts among them, mark
/// files executable, so the bits are a change like any other: preconditioned,
/// journaled and undoable. Only the nine permission bits are set, and a
/// sticky bit already on a directory stays. Setting the bits a path already
/// has changes nothing and journals nothing.
pub async fn set_mode(
	context: &CoreContext,
	input: SetModeInput,
) -> Result<WriteOutcome, WriteError> {
	set_mode_in(context, input, WriteTurn::own().await).await
}

/// [`set_mode`] in a turn the caller already holds.
pub async fn set_mode_in(
	context: &CoreContext,
	input: SetModeInput,
	turn: WriteTurn,
) -> Result<WriteOutcome, WriteError> {
	let scope = writable(context, &input.token, "agent.set_mode", &input.path).await?;
	if Bucket::of(context, &scope).await?.is_some() {
		return Err(WriteError::Invalid(
			"bucket objects have no permission bits".to_string(),
		));
	}
	let (current, metadata) =
		state::read_until(context, &scope.root, &scope.path, turn.cancel.clone()).await?;
	check(&input.expect, &current)?;
	if !matches!(current.kind, Some(PathKind::File | PathKind::Directory)) {
		return Err(WriteError::Invalid(format!(
			"{} is not a regular file or directory",
			current.path
		)));
	}
	let metadata = metadata.ok_or_else(|| stale(current.clone()))?;
	let before = attributes::read(&scope.path)
		.await
		.map_err(|e| WriteError::Io(format!("read the mode: {e}")))?
		.mode
		.ok_or_else(|| WriteError::Invalid("file modes are Unix only".to_string()))?;
	let wanted = (input.mode & 0o777) | (before & 0o1000);
	let id = Uuid::now_v7();
	if wanted == before {
		return finish(
			context,
			&scope,
			agent(&scope),
			id,
			Vec::new(),
			&scope.path,
			false,
			None,
		)
		.await;
	}
	unchanged(context, &scope, &current, &metadata, &turn).await?;
	still_inside(&scope).await?;
	turn.proceed()?;
	space_events::claim(&[&scope.path]);
	let to = Attributes {
		mode: Some(wanted),
		..Attributes::default()
	};
	attributes::apply(&scope.path, &to)
		.await
		.map_err(|e| WriteError::Io(format!("set the mode: {e}")))?;
	let effects = vec![Effect::Attributes {
		path: scope.path.clone(),
		from: Attributes {
			mode: Some(before),
			..Attributes::default()
		},
		to,
	}];
	let hash = current.content_hash.clone();
	finish(
		context,
		&scope,
		agent(&scope),
		id,
		effects,
		&scope.path,
		false,
		hash,
	)
	.await
}

async fn writable(
	context: &CoreContext,
	token: &str,
	op: &str,
	path: &Path,
) -> Result<GrantScope, WriteError> {
	let scope = authorize(context, &Access::new(token, op, path, GrantCap::ReadWrite))
		.await?
		.scope;
	if scope.relative.as_os_str().is_empty() {
		return Err(WriteError::Invalid(
			"name a path inside the granted directory".to_string(),
		));
	}
	// A grant can cover a folder that holds Spacedrive's own data. The owner
	// decides about that on this device; a paired device does not reach it.
	// A bucket's objects are not on this disk.
	let checked = Caller::current().peer().is_some() && BucketUrl::parse(&scope.path).is_none();
	if checked && !peer_paths::may_change(context, &scope.path).await {
		return Err(GrantError::Protected(scope.relative.display().to_string()).into());
	}
	Ok(scope)
}

/// Refuse when the path changed since its precondition was checked.
///
/// A file is compared on size and modification time. A directory's own
/// times say nothing about its children, so its listing is hashed again.
async fn unchanged(
	context: &CoreContext,
	scope: &GrantScope,
	checked: &PathState,
	metadata: &std::fs::Metadata,
	turn: &WriteTurn,
) -> Result<(), WriteError> {
	let holds = if metadata.is_dir() {
		let (path, cancel) = (scope.path.clone(), turn.cancel.clone());
		tokio::task::spawn_blocking(move || state::disk(&path, &cancel))
			.await
			.map_err(|e| WriteError::Io(format!("state: {e}")))??
			.content_hash
			== checked.content_hash
	} else {
		Subject::of(metadata).still_holds(&scope.path).await
	};
	if holds {
		return Ok(());
	}
	Err(stale(
		state::read(context, &scope.root, &scope.path).await?.0,
	))
}

/// Refuse to move or delete a directory that holds a path the grant
/// protects, since authorizing the directory does not authorize what is in
/// it. A move also checks where each path would land, under `landing`.
/// Links are not followed: a link is moved or trashed as itself.
async fn no_protected_descendant(
	context: &CoreContext,
	scope: &GrantScope,
	landing: Option<&Path>,
	turn: &WriteTurn,
) -> Result<(), WriteError> {
	let protection = Protection::of(context, &scope.path, scope.library_id).await;
	let landing = match landing {
		Some(landing) => Some(Protection::of(context, landing, scope.library_id).await),
		None => None,
	};
	let (root, dir) = (scope.root.clone(), scope.path.clone());
	let top = dir.clone();
	let cancel = turn.cancel.clone();
	let found = tokio::task::spawn_blocking(move || -> Result<Option<String>, WriteError> {
		let mut pending = vec![dir];
		while let Some(dir) = pending.pop() {
			if cancel.load(Ordering::Relaxed) {
				return Err(WriteError::Cancelled);
			}
			let entries = std::fs::read_dir(&dir)
				.map_err(|e| WriteError::Io(format!("list {}: {e}", state::shown(&root, &dir))))?;
			for entry in entries {
				let entry = entry.map_err(|e| WriteError::Io(format!("list: {e}")))?;
				let path = entry.path();
				let below = path.strip_prefix(&top).unwrap_or(&path);
				let protected = protection.find_below(below).is_some()
					|| landing
						.as_ref()
						.is_some_and(|landing| landing.find_below(below).is_some());
				if protected {
					return Ok(Some(state::shown(&root, &path)));
				}
				if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
					pending.push(path);
				}
			}
		}
		Ok(None)
	})
	.await
	.map_err(|e| WriteError::Io(format!("list: {e}")))??;
	match found {
		Some(path) => Err(GrantError::Protected(path).into()),
		None => Ok(()),
	}
}

/// Resolve the request again just before it lands, so a directory in its
/// path swapped for a link since the grant check is caught rather than
/// written through.
async fn still_inside(scope: &GrantScope) -> Result<(), WriteError> {
	let (root, relative) = (scope.root.clone(), scope.relative.clone());
	let resolved = tokio::task::spawn_blocking(move || scope::resolve(&root, &relative))
		.await
		.map_err(|e| WriteError::Io(format!("resolve: {e}")))??;
	if resolved.path != scope.path {
		return Err(GrantError::Escape(scope.relative.display().to_string()).into());
	}
	Ok(())
}

/// Create the missing directories above `path`, top down, journaling each.
/// Bring a change to a bucket object into its source's records.
async fn relist(context: &CoreContext, library: Uuid, path: &Path) {
	if let Some(library) = context.get_library(library).await {
		crate::ops::sources::rescan::rescan_soon(library, path);
	}
}

async fn make_parents(root: &Path, path: &Path) -> Result<Vec<Effect>, WriteError> {
	let mut missing = Vec::new();
	let mut current = path.parent();
	while let Some(dir) = current {
		if !dir.starts_with(root) {
			break;
		}
		match std::fs::symlink_metadata(dir) {
			Ok(meta) if meta.is_dir() => break,
			Ok(_) => {
				return Err(WriteError::Invalid(format!(
					"{} is not a directory",
					state::shown(root, dir)
				)))
			}
			Err(_) => missing.push(dir.to_path_buf()),
		}
		current = dir.parent();
	}
	let mut effects = Vec::new();
	for dir in missing.into_iter().rev() {
		space_events::claim(&[&dir]);
		match tokio::fs::create_dir(&dir).await {
			Ok(()) => {
				let meta = std::fs::symlink_metadata(&dir).ok();
				effects.push(Effect::created(dir, meta.as_ref()));
			}
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
			Err(e) => return Err(WriteError::Io(format!("create directory: {e}"))),
		}
	}
	Ok(effects)
}

/// Take back the directories a refused write made, newest first. Each is
/// removed only while it is empty.
async fn remove_made(made: &[Effect]) {
	for effect in made.iter().rev() {
		if let Effect::Created { path, .. } = effect {
			let _ = tokio::fs::remove_dir(path).await;
		}
	}
}

async fn stage(context: &CoreContext, destination: &Path) -> Result<StagedReceive, WriteError> {
	StagedReceive::create(destination, Some(&context.data_dir.join(JOURNAL_DIR)))
		.await
		.map_err(|e| WriteError::Io(format!("stage: {e}")))
}

/// Fill the partial from a write's source. `base` is the file a byte-range
/// write lays its bytes over.
async fn fill_partial(
	partial: &Path,
	fill: Fill,
	base: Option<(PathBuf, u64)>,
) -> Result<(), WriteError> {
	match fill {
		Fill::Bytes { bytes, .. } => write_bytes(partial, &bytes, base).await,
		Fill::With(write) => write(partial.to_path_buf()).await.map_err(WriteError::Io),
	}
}

/// Fill the partial: `bytes` alone, or `bytes` laid over a copy of
/// `base` at an offset.
async fn write_bytes(
	partial: &Path,
	bytes: &[u8],
	base: Option<(PathBuf, u64)>,
) -> Result<(), WriteError> {
	let (partial, bytes) = (partial.to_path_buf(), bytes.to_vec());
	tokio::task::spawn_blocking(move || -> std::io::Result<()> {
		let offset = match base {
			Some((base, offset)) => {
				std::fs::copy(&base, &partial)?;
				offset
			}
			None => 0,
		};
		let mut file = std::fs::OpenOptions::new().write(true).open(&partial)?;
		file.seek(SeekFrom::Start(offset))?;
		file.write_all(&bytes)
	})
	.await
	.map_err(|e| WriteError::Io(format!("write: {e}")))?
	.map_err(|e| WriteError::Io(format!("write: {e}")))
}

/// Rename the partial to `wanted`, or to the next conflict name when
/// something took `wanted` meanwhile. Answers where it landed.
async fn commit(staged: &mut StagedReceive, mut wanted: PathBuf) -> Result<PathBuf, WriteError> {
	loop {
		space_events::claim(&[&wanted]);
		match staged.commit_new(&wanted).await {
			Ok(()) => return Ok(wanted),
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
				wanted = conflict_name(&wanted, false);
			}
			Err(e) => return Err(WriteError::Io(format!("commit: {e}"))),
		}
	}
}

/// Journal the effects under the write's id and answer with the result.
#[allow(clippy::too_many_arguments)]
async fn finish(
	context: &CoreContext,
	scope: &GrantScope,
	who: Attribution,
	id: Uuid,
	effects: Vec<Effect>,
	landed: &Path,
	conflict: bool,
	before: Option<String>,
) -> Result<WriteOutcome, WriteError> {
	let undo = journal(context, scope.library_id, who.grant, id, &effects).await;
	let (state, _) = state::read(context, &scope.root, landed).await?;
	// Still inside the write's turn, so no other agent write lands between
	// the journal row and this space's record of the change.
	space_events::record_effects(
		context,
		Attribution { undo, ..who },
		&effects,
		Some((landed, before, state.content_hash.clone())),
	)
	.await;
	info!(
		grant = ?who.grant,
		origin = who.origin.as_str(),
		path = %state.path,
		conflict,
		effects = effects.len(),
		"write"
	);
	Ok(WriteOutcome {
		requested: state::shown(&scope.root, &scope.path),
		state,
		conflict,
		undo,
	})
}

pub(super) async fn journal(
	context: &CoreContext,
	library_id: Uuid,
	grant_id: Option<Uuid>,
	id: Uuid,
	effects: &[Effect],
) -> Option<Uuid> {
	if effects.is_empty() {
		return None;
	}
	let library = context.libraries().await.get_library(library_id).await?;
	match library
		.jobs()
		.database()
		.append_journal_for(JobId(id), grant_id, effects)
		.await
	{
		Ok(()) => Some(id),
		Err(e) => {
			// The write landed; only its undo is lost, and the outcome says so.
			warn!(write = %id, error = %e, "could not journal an agent write");
			None
		}
	}
}
