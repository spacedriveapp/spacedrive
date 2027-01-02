//! Deleting from A the files a comparison with B sorts into one set.
//!
//! The comparison is the job's input, so the job derives the set itself as it
//! runs instead of trusting a list a client computed earlier: it drains the
//! matcher the compare query pages, in the same order, and checkpoints the
//! cursor after each batch, so a restart resumes where it stopped.
//!
//! A file in both is a copy A can lose only if B's copy holds the same bytes,
//! and the comparison matched them on hashes the index stored earlier, or on
//! size and modification time where a side is unhashed. So before removing one
//! the job reads both on disk ([`super::verify`]), the rule the content ladder
//! exists for: never delete one copy of two on the strength of a guess. What a
//! read learns is written back to the store. A pair whose bytes differ stays in
//! A and is reported as skipped; one that could not be checked, or that changed
//! after it was indexed, as failed.
//!
//! The other sets name files with no copy in B, so nothing stands for them and
//! they are removed as listed.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

use sd_store::ContentIdentity;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	domain::{content_identity::ContentHashGenerator, SdPath},
	infra::{
		job::{generic_progress::GenericProgress, prelude::*},
		query::QueryError,
	},
	ops::paths::compare::{
		open_folders, CompareBy, CompareCursor, CompareSet, Comparison, Keyed, Matcher, Side,
		Sorted,
	},
};

use super::job::{DeleteMode, DeleteOutput, Tally};
use super::strategy::{DeleteStrategy, LocalDeleteStrategy};
use super::trashed::holders;
use super::verify::{remove, Kept};

/// Files settled and removed between checkpoints.
const BATCH: usize = 256;

pub(super) async fn delete(
	ctx: &JobContext<'_>,
	comparison: &Comparison,
	mode: DeleteMode,
	started_at: Instant,
) -> JobResult<DeleteOutput> {
	let context = ctx.library().core_context().clone();
	let show = comparison.show;
	let after: Option<CompareCursor> = ctx.load_state().await?;
	if after.is_some() {
		ctx.log("Resuming from the last checkpoint");
	}

	// The index alone says how much there is, so progress has a total and
	// the log says what the job is about to do.
	ctx.progress(Progress::Indeterminate("Counting".to_string()));
	let (total, total_bytes) = count(&context, comparison, after.as_ref()).await?;
	ctx.log(format!(
		"{total} files ({total_bytes} bytes) {} to {}",
		set_name(show),
		mode.label()
	));

	let (mut a, mut b) = open_folders(&context, comparison, after.as_ref())
		.await
		.map_err(failed)?;
	let mut matcher = match comparison.by {
		CompareBy::Path => Matcher::by_path(&mut a, &mut b),
		CompareBy::Content => Matcher::by_content(&mut a, &b, Side::A),
	};

	let mut tally = Tally::default();
	let mut handled = 0u64;
	loop {
		ctx.check_interrupt().await?;
		let mut batch = Vec::with_capacity(BATCH);
		while batch.len() < BATCH {
			match matcher.next().await.map_err(failed)? {
				Some(sorted) if sorted.set == show => batch.push(sorted),
				Some(_) => continue,
				None => break,
			}
		}
		if batch.is_empty() {
			break;
		}
		let cursor = batch.last().and_then(Sorted::key).cloned();
		handled += batch.len() as u64;

		if show == CompareSet::Both {
			let learned =
				remove_held(ctx, &matcher, comparison.by, batch, &mode, &mut tally).await?;
			record_learned(ctx, &context, learned).await;
		} else {
			let paths: Vec<SdPath> = batch
				.into_iter()
				.filter_map(|sorted| sorted.a)
				.map(|file| SdPath::local(file.path))
				.collect();
			if !paths.is_empty() {
				let results = LocalDeleteStrategy
					.execute(ctx, &paths, mode.clone())
					.await
					.map_err(|e| JobError::execution(format!("Strategy execution failed: {e}")))?;
				let effects = tally.record(results);
				ctx.record(effects).await;
			}
		}

		ctx.progress(Progress::generic(
			GenericProgress::new(
				(handled as f32 / total.max(1) as f32).min(1.0),
				"Deleting",
				format!("{handled} of {total} files"),
			)
			.with_completion(handled, total)
			.with_bytes(tally.bytes, total_bytes)
			.with_errors(tally.failed.len() as u64, tally.skipped.len() as u64),
		));
		if let Some((directory, name)) = cursor {
			ctx.checkpoint_with_state(&CompareCursor { directory, name })
				.await?;
		}
	}

	ctx.log(format!(
		"Delete operation completed: {} deleted, {} skipped, {} failed",
		tally.deleted,
		tally.skipped.len(),
		tally.failed.len()
	));
	Ok(tally.into_output(mode, started_at))
}

/// How many of A's files the set holds from `after` on, and their bytes.
async fn count(
	context: &CoreContext,
	comparison: &Comparison,
	after: Option<&CompareCursor>,
) -> JobResult<(u64, u64)> {
	let (mut a, mut b) = open_folders(context, comparison, after)
		.await
		.map_err(failed)?;
	let mut matcher = match comparison.by {
		CompareBy::Path => Matcher::by_path(&mut a, &mut b),
		CompareBy::Content => Matcher::by_content(&mut a, &b, Side::A),
	};
	let (mut files, mut bytes) = (0, 0);
	while let Some(sorted) = matcher.next().await.map_err(failed)? {
		if sorted.set == comparison.show {
			files += 1;
			bytes += sorted
				.a
				.as_ref()
				.and_then(|file| file.entry.size)
				.unwrap_or(0)
				.max(0) as u64;
		}
	}
	Ok((files, bytes))
}

/// Remove those of a batch of A's files in both whose copy in B holds the same
/// bytes on disk. Returns what the reads learned, for the stores.
async fn remove_held(
	ctx: &JobContext<'_>,
	matcher: &Matcher<'_>,
	by: CompareBy,
	batch: Vec<Sorted>,
	mode: &DeleteMode,
	tally: &mut Tally,
) -> JobResult<Vec<Learned>> {
	let mut learned = Vec::new();
	match by {
		// The copy is the file at the same place in B.
		CompareBy::Path => {
			for sorted in batch {
				let Some(file) = sorted.a else {
					continue;
				};
				let mut kept: Vec<Kept> = sorted.b.into_iter().map(Kept::new).collect();
				remove(ctx, &file, &mut kept, mode, tally, &mut learned).await?;
			}
		}
		// B may hold a sampled hash on more than one content row, one per set
		// of bytes read in full plus one for the unread copies, so a file in A
		// may match any of the holders.
		CompareBy::Content => {
			let files: Vec<Keyed> = batch.into_iter().filter_map(|sorted| sorted.a).collect();
			let contents: Vec<String> = files
				.iter()
				.filter_map(|file| file.entry.sampled_hash.clone())
				.collect();
			let mut held: HashMap<String, Vec<Kept>> = HashMap::new();
			for holder in holders(matcher, &contents).await.map_err(failed)? {
				if let Some(sampled) = holder.entry.sampled_hash.clone() {
					held.entry(sampled).or_default().push(Kept::new(holder));
				}
			}
			for file in files {
				let kept = file
					.entry
					.sampled_hash
					.as_ref()
					.and_then(|sampled| held.get_mut(sampled))
					.map_or(&mut [][..], Vec::as_mut_slice);
				remove(ctx, &file, kept, mode, tally, &mut learned).await?;
			}
		}
	}
	Ok(learned)
}

/// The identity the store should learn for a file it had no integrity hash
/// for, now that its bytes were read in full and hashed to `integrity`.
///
/// The confirmed row keeps the sampled hash so candidate lookups reach it, so
/// it is computed here for a file the sampled tier has not reached.
pub(super) async fn learn(file: &Keyed, integrity: &str) -> Result<Learned, String> {
	let sampled = match &file.entry.sampled_hash {
		Some(hash) => hash.clone(),
		None => ContentHashGenerator::generate_content_hash(&file.path)
			.await
			.map_err(|error| error.to_string())?,
	};
	Ok(Learned {
		root: file.root.clone(),
		uuid: file.entry.uuid,
		identity: ContentIdentity {
			sampled_hash: Some(sampled),
			integrity_hash: Some(integrity.to_string()),
			size: file.entry.size,
			kind: None,
			kind_name: None,
		},
	})
}

/// What a read in full learned about a file, for its source's store.
pub(super) struct Learned {
	root: Arc<PathBuf>,
	uuid: Uuid,
	identity: ContentIdentity,
}

/// Write what the batch's reads learned to each source's store.
pub(super) async fn record_learned(
	ctx: &JobContext<'_>,
	context: &CoreContext,
	learned: Vec<Learned>,
) {
	let mut by_root: HashMap<Arc<PathBuf>, Vec<(Uuid, ContentIdentity)>> = HashMap::new();
	for learnt in learned {
		by_root
			.entry(learnt.root)
			.or_default()
			.push((learnt.uuid, learnt.identity));
	}
	for (root, identities) in by_root {
		let Some(store) = context.volume_index().store_for(&root).await else {
			continue;
		};
		store.identified(identities).await;
		if let Err(error) = store.flush().await {
			ctx.add_warning(format!(
				"Could not record what was read of {}: {error}",
				root.display()
			));
		}
	}
}

fn set_name(set: CompareSet) -> &'static str {
	match set {
		CompareSet::OnlyA => "only in A",
		CompareSet::OnlyB => "only in B",
		CompareSet::Both => "in both",
		CompareSet::Different => "different in B",
	}
}

fn failed(error: QueryError) -> JobError {
	JobError::execution(error.to_string())
}
