//! Putting a finished item at its destination.
//!
//! The job looks at the destination before it starts, but a copy can take
//! hours and anything may take the name meanwhile. The last step therefore
//! never replaces: it refuses a taken name, and what the person chose for a
//! conflict is applied then, to bytes that are already complete.

use std::{
	io,
	path::{Path, PathBuf},
};

use super::{
	carry::{Carried, Manifest, Stamp},
	itself::{refuse_renaming_onto_itself, refuse_replacing_own_target},
	own::{taken_by_own, OwnItems},
};
use crate::{
	infra::job::{journal::Effect, prelude::*},
	ops::{
		files::{merge::job::unique_name, trash},
		spaces::events::{hold, Held},
	},
	service::network::protocol::staged_receive::rename_noreplace,
};

/// Names tried before giving up on a destination that keeps being taken.
const ATTEMPTS: usize = 100;

/// What to do when the destination was taken after the job checked it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenTaken {
	/// Leave what is there and refuse the item.
	Refuse,
	/// Take the next numbered name.
	Number,
	/// Move what is there to the trash, then take its name.
	Trash,
}

/// How one source takes its place, and where it ended up.
pub struct Placing {
	when_taken: WhenTaken,
	/// The name asked for, which numbered names count from.
	asked: PathBuf,
	landed: Option<PathBuf>,
	refused: Option<PathBuf>,
	/// Names chosen here, which the watcher must see as the job's own.
	held: Vec<Held>,
	/// What a move has carried across so far. `None` for a copy, which keeps
	/// its source.
	manifest: Option<Manifest>,
	/// What the job has put in place so far, which it never replaces.
	own: Option<OwnItems>,
}

impl Placing {
	pub fn new(when_taken: WhenTaken, asked: &Path) -> Self {
		Self {
			when_taken,
			asked: asked.to_path_buf(),
			landed: None,
			refused: None,
			held: Vec::new(),
			manifest: None,
			own: None,
		}
	}

	/// Add what is put in place to `own`, and replace nothing in there.
	pub(crate) fn sparing(mut self, own: &OwnItems) -> Self {
		self.own = Some(own.clone());
		self
	}

	/// The source is removed afterward, so links are carried as links and
	/// everything carried is noted.
	pub(super) fn for_move(mut self) -> Self {
		self.manifest = Some(Manifest::new());
		self
	}

	pub(super) fn is_move(&self) -> bool {
		self.manifest.is_some()
	}

	/// Note that `from`, which was `was` before it was copied, is now at `to`.
	pub(super) fn carried(&mut self, from: &Path, was: Stamp, to: PathBuf) {
		if let Some(manifest) = &mut self.manifest {
			manifest.insert(from.to_path_buf(), Carried { was, to });
		}
	}

	pub(super) fn take_manifest(&mut self) -> Manifest {
		self.manifest.take().unwrap_or_default()
	}

	/// Whether what is at the destination may be replaced.
	pub(crate) fn replaces(&self) -> bool {
		self.when_taken == WhenTaken::Trash
	}

	/// Where the source itself landed, once it has.
	pub fn landed(&self) -> Option<&Path> {
		self.landed.as_deref()
	}

	/// Whether the last item refused was the one meant for `to`.
	pub fn refused(&self, to: &Path) -> bool {
		self.refused.as_deref() == Some(to)
	}

	/// Rename `from` to `to` without replacing anything where the filesystem
	/// allows it; see `rename_noreplace` for the rest. There, a failure can
	/// also leave the file at `to` as well as, or instead of, `from`. Answers
	/// with where it landed.
	///
	/// `source` is the item on this device that `from` is or was copied from,
	/// which is never set aside to make room for itself. `None` only for an
	/// item that came from another device.
	pub(crate) async fn put(
		&mut self,
		ctx: &JobContext<'_>,
		from: &Path,
		to: &Path,
		source: Option<&Path>,
	) -> io::Result<PathBuf> {
		let is_dir = tokio::fs::symlink_metadata(from).await?.is_dir();
		let from = from.to_path_buf();
		let at = self
			.take(ctx, to, is_dir, source, move |to| {
				// A folder on the way may have become a link since the job
				// looked, which would make this the item's own name.
				refuse_renaming_onto_itself(&from, to)?;
				rename_noreplace(&from, to)
			})
			.await?;
		if let Some(own) = &self.own {
			own.add(&at).await;
		}
		Ok(at)
	}

	/// Make a new folder at `to` and answer where it is, so a copy never
	/// mixes its files into a folder that appeared.
	pub(crate) async fn folder(&mut self, ctx: &JobContext<'_>, to: &Path) -> io::Result<PathBuf> {
		// A folder replaces nothing, so there is no source to spare.
		self.take(ctx, to, true, None, |to| std::fs::create_dir(to))
			.await
	}

	async fn take(
		&mut self,
		ctx: &JobContext<'_>,
		to: &Path,
		is_dir: bool,
		source: Option<&Path>,
		attempt: impl Fn(&Path) -> io::Result<()> + Clone + Send + 'static,
	) -> io::Result<PathBuf> {
		// Files inside a folder being copied number from their own names.
		let itself = to.parent() == self.asked.parent();
		let mut target = to.to_path_buf();
		for _ in 0..ATTEMPTS {
			before_placing(&target);
			let (attempt, at) = (attempt.clone(), target.clone());
			match tokio::task::spawn_blocking(move || attempt(&at))
				.await
				.map_err(io::Error::other)?
			{
				Ok(()) => {
					if itself {
						self.landed = Some(target.clone());
					}
					return Ok(target);
				}
				Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
				Err(error) => return Err(error),
			}
			ctx.log(format!(
				"Something appeared at {} during the operation",
				target.display()
			));
			match self.when_taken {
				WhenTaken::Refuse => break,
				WhenTaken::Number => {
					target = unique_name(if itself { &self.asked } else { to }).await;
					self.held.push(hold(&[&target]));
				}
				WhenTaken::Trash => {
					let Ok(there) = tokio::fs::symlink_metadata(&target).await else {
						continue;
					};
					// A folder is never replaced whole, nor by a file.
					if is_dir || there.is_dir() {
						break;
					}
					if let Some(own) = &self.own {
						if own.has(&target).await {
							self.refused = Some(to.to_path_buf());
							return Err(taken_by_own(&target));
						}
					}
					// Last before the trash: a folder on the way may have
					// become a link, and what is there is then the source.
					if let Some(source) = source {
						refuse_replacing_own_target(source, &target)
							.await
							.map_err(io::Error::other)?;
					}
					let location =
						trash::trash(&target, ctx.volume_manager().as_deref(), ctx.id()).await?;
					ctx.record(vec![Effect::trashed(
						target.clone(),
						location,
						Some(&there),
					)])
					.await;
				}
			}
		}
		self.refused = Some(to.to_path_buf());
		Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			format!(
				"something else appeared at {} during the operation, and it was left alone",
				target.display()
			),
		))
	}
}

#[cfg(test)]
pub(crate) use tests::{
	across_volumes, assert_unlink_hook_ran, before_placing, before_reading, before_unlinking,
	before_verifying, when_across_volumes, when_placing, when_unlinking,
};

#[cfg(not(test))]
#[inline(always)]
fn before_placing(_to: &Path) {}

/// Whether a merge into `_destination` is across volumes, which a test can
/// say of one folder when the fixture has only one volume.
#[cfg(not(test))]
#[inline(always)]
pub(crate) fn across_volumes(_destination: &Path) -> bool {
	false
}

/// Runs right before a streaming copy opens `from`.
#[cfg(not(test))]
#[inline(always)]
pub(crate) fn before_reading(_from: &Path) {}

/// Runs between copying `from` and reading it again to verify the copy.
#[cfg(not(test))]
#[inline(always)]
pub(super) fn before_verifying(_from: &Path) -> io::Result<()> {
	Ok(())
}

/// Runs between giving an item its new name and removing its old one, `from`.
#[cfg(not(test))]
#[inline(always)]
pub(crate) fn before_unlinking(_from: &Path) -> io::Result<()> {
	Ok(())
}

#[cfg(test)]
mod tests;
