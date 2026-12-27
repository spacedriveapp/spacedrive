//! The fixed content of the frozen public demo library, checked on the
//! daemon before any scene is rendered from it. A daemon that cannot read a
//! library still answers: folders list empty and then refill from a disk walk
//! under new record ids, so a scene can look plausible and be wrong.
//!
//! The expectation is `scripts/demo-corpus/expectation-schema8.json`, shared
//! with CI's shell checks, and `scripts/demo-corpus/expect.py` states the
//! rules both follow: wait for the source without reading a folder, then
//! judge the first answer to each request and retry nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _};
use serde::{Deserialize, Serialize};

use sd_client::CoreClient;
use sd_native_services::{rpc, wire};

const EXPECTATION: &str = include_str!("../../../../scripts/demo-corpus/expectation-schema8.json");

/// How long the daemon may take to show the source attached and idle.
const READY_TIMEOUT: Duration = Duration::from_secs(60);

/// How long one request may take to be answered.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// How many differences of one folder are spelled out.
const SHOWN: usize = 5;

#[derive(Deserialize)]
struct Expectation {
	search: Search,
	/// The photo, relative to the corpus, that must have a thumbnail.
	thumbnail: String,
	folders: BTreeMap<String, BTreeMap<String, Entry>>,
}

#[derive(Deserialize)]
struct Search {
	query: String,
	total: u64,
}

/// `[id, type, size]`, and for a folder `[id, type, size, total]`: a listing
/// reports a folder's own size while the store answers it and its recursive
/// total once the index does.
#[derive(Deserialize)]
#[serde(from = "Vec<serde_json::Value>")]
struct Entry {
	id: String,
	kind: String,
	sizes: Vec<u64>,
}

impl From<Vec<serde_json::Value>> for Entry {
	fn from(row: Vec<serde_json::Value>) -> Self {
		let text = |index: usize| {
			row.get(index)
				.and_then(serde_json::Value::as_str)
				.unwrap_or_default()
				.to_string()
		};
		Entry {
			id: text(0),
			kind: text(1),
			sizes: row.iter().filter_map(serde_json::Value::as_u64).collect(),
		}
	}
}

/// Check the library the daemon has open against the expectation, under
/// `corpus`. The error names everything that differed.
pub async fn check(
	client: &CoreClient,
	library: &wire::LibraryInfo,
	corpus: &Path,
) -> anyhow::Result<()> {
	let expectation: Expectation =
		serde_json::from_str(EXPECTATION).context("read the demo library expectation")?;
	wait_attached(client, library, corpus).await?;

	let mut differences = Vec::new();
	// Deepest first, so no listing of a parent comes before its child's.
	let mut folders: Vec<_> = expectation.folders.iter().collect();
	folders.sort_by_key(|(name, _)| std::cmp::Reverse(name.matches('/').count()));
	for (folder, want) in folders {
		let input = wire::DirectoryListingInput {
			path: physical(corpus.join(folder)),
			limit: None,
			include_hidden: Some(false),
			sort_by: wire::DirectorySortBy::Name,
			folders_first: None,
			overlay: None,
			offset: None,
			after: None,
		};
		match ask::<_, wire::DirectoryListingOutput>(client, &input, library).await {
			Ok(listing) => differences.extend(listing_differences(folder, want, &listing)),
			Err(error) => differences.push(format!("{folder}: listing failed: {error:#}")),
		}
	}

	let Search { query, total } = expectation.search;
	let input = SearchInput::new(query.clone());
	match ask::<_, SearchOutput>(client, &input, library).await {
		Ok(found) if found.total_found == total && found.total_is_exact => {}
		Ok(found) => differences.push(format!(
			"search {query:?}: {} results (exact: {}), expected {total}",
			found.total_found, found.total_is_exact
		)),
		Err(error) => differences.push(format!("search {query:?} failed: {error:#}")),
	}

	let photo = expectation.thumbnail;
	let input = SidecarsInput {
		path: physical(corpus.join(&photo)),
	};
	match ask::<_, Option<Sidecars>>(client, &input, library).await {
		Ok(answer) => {
			let has_tile = answer.is_some_and(|answer| {
				answer.sidecars.iter().any(|sidecar| {
					sidecar.kind == "thumb" && sidecar.variant == "tile" && sidecar.format == "webp"
				})
			});
			if !has_tile {
				differences.push(format!("thumbnail missing for {photo}"));
			}
		}
		Err(error) => differences.push(format!("thumbnail of {photo}: {error:#}")),
	}

	if !differences.is_empty() {
		bail!(
			"the library does not show the frozen demo content:\n  {}\nFor a library that is not the frozen demo library, pass --unchecked-library.",
			differences.join("\n  ")
		);
	}
	Ok(())
}

/// Wait until a source is attached and idle at `corpus`. Reads no folder.
async fn wait_attached(
	client: &CoreClient,
	library: &wire::LibraryInfo,
	corpus: &Path,
) -> anyhow::Result<()> {
	let deadline = Instant::now() + READY_TIMEOUT;
	let input = wire::ListSourcesInput {
		data_type: Some("filesystem".to_string()),
		include_hidden: false,
	};
	loop {
		let sources: Vec<wire::SourceInfo> = ask(client, &input, library).await?;
		let ready = sources.iter().any(|source| {
			source.attached
				&& source.status == "idle"
				&& source
					.root
					.as_deref()
					.is_some_and(|root| same_folder(Path::new(root), corpus))
		});
		if ready {
			return Ok(());
		}
		if Instant::now() > deadline {
			let seen: Vec<String> = sources
				.iter()
				.map(|source| {
					format!(
						"{} at {:?}, attached: {}, {}",
						source.name, source.root, source.attached, source.status
					)
				})
				.collect();
			bail!(
				"no source was attached and idle at {} within {}s: {}",
				corpus.display(),
				READY_TIMEOUT.as_secs(),
				seen.join("; ")
			);
		}
		tokio::time::sleep(Duration::from_millis(200)).await;
	}
}

async fn ask<Q: wire::Op, O: serde::de::DeserializeOwned>(
	client: &CoreClient,
	input: &Q,
	library: &wire::LibraryInfo,
) -> anyhow::Result<O> {
	tokio::time::timeout(ANSWER_TIMEOUT, rpc::query(client, input, Some(library.id)))
		.await
		.with_context(|| format!("no answer in {}s", ANSWER_TIMEOUT.as_secs()))?
}

/// A path on the daemon's own device.
fn physical(path: std::path::PathBuf) -> wire::SdPath {
	wire::SdPath::Physical {
		device_slug: "local".to_string(),
		path,
	}
}

/// Whether two spellings name one folder. The daemon spells a folder on the
/// macOS data volume from `/System/Volumes/Data`.
fn same_folder(left: &Path, right: &Path) -> bool {
	let (Ok(a), Ok(b)) = (fs::metadata(left), fs::metadata(right)) else {
		return false;
	};
	#[cfg(unix)]
	{
		use std::os::unix::fs::MetadataExt as _;
		(a.dev(), a.ino()) == (b.dev(), b.ino())
	}
	#[cfg(not(unix))]
	{
		let _ = (a, b);
		fs::canonicalize(left).ok() == fs::canonicalize(right).ok()
	}
}

/// How a folder's first listing differs from what it holds.
fn listing_differences(
	folder: &str,
	want: &BTreeMap<String, Entry>,
	listing: &wire::DirectoryListingOutput,
) -> Vec<String> {
	if listing.files.is_empty() {
		return vec![format!(
			"{folder}: first listing is empty, expected {} entries",
			want.len()
		)];
	}
	// The name on disk: `name` and `extension` do not keep its spelling.
	let got: BTreeMap<String, &wire::File> = listing
		.files
		.iter()
		.filter_map(|file| match &file.sd_path {
			wire::SdPath::Physical { path, .. } => {
				Some((path.file_name()?.to_string_lossy().into_owned(), file))
			}
			_ => None,
		})
		.collect();
	let mut out = Vec::new();
	if got.len() != listing.files.len() {
		out.push("a name is listed twice or has no path".to_string());
	}
	if listing.total_count as usize != want.len() || listing.has_more {
		out.push(format!(
			"total_count {}, expected {}",
			listing.total_count,
			want.len()
		));
	}
	let wanted: BTreeSet<&String> = want.keys().collect();
	let listed: BTreeSet<&String> = got.keys().collect();
	let missing: Vec<_> = wanted.difference(&listed).collect();
	let extra: Vec<_> = listed.difference(&wanted).collect();
	if !missing.is_empty() {
		out.push(format!(
			"{} missing, such as {:?}",
			missing.len(),
			&missing[..missing.len().min(3)]
		));
	}
	if !extra.is_empty() {
		out.push(format!(
			"{} unexpected, such as {:?}",
			extra.len(),
			&extra[..extra.len().min(3)]
		));
	}
	for (name, entry) in want {
		let Some(file) = got.get(name) else {
			continue;
		};
		let id = file.id.to_string();
		if id != entry.id {
			out.push(format!("{name}: record id {id}, expected {}", entry.id));
		}
		let kind = format!("{:?}", file.kind).to_lowercase();
		if kind != entry.kind {
			out.push(format!("{name}: type {kind}, expected {}", entry.kind));
		}
		if !entry.sizes.contains(&file.size) {
			let allowed: Vec<String> = entry.sizes.iter().map(u64::to_string).collect();
			out.push(format!(
				"{name}: size {}, expected {}",
				file.size,
				allowed.join(" or ")
			));
		}
	}
	if out.len() > SHOWN {
		let more = out.len() - SHOWN;
		out.truncate(SHOWN);
		out.push(format!("and {more} more differences"));
	}
	out.into_iter()
		.map(|line| format!("{folder}: {line}"))
		.collect()
}

/// Mirrors `sd_core::ops::search::FileSearchInput`, as `sd-cli search files`
/// sends it with no options.
#[derive(Serialize)]
struct SearchInput {
	query: String,
	scope: wire::SearchScope,
	mode: &'static str,
	filters: BTreeMap<String, String>,
	sort: SearchSort,
	pagination: SearchPage,
}

#[derive(Serialize)]
struct SearchSort {
	field: &'static str,
	direction: &'static str,
}

#[derive(Serialize)]
struct SearchPage {
	limit: u32,
	offset: u32,
}

impl SearchInput {
	fn new(query: String) -> Self {
		SearchInput {
			query,
			scope: wire::SearchScope::Library,
			mode: "Normal",
			filters: BTreeMap::new(),
			sort: SearchSort {
				field: "Relevance",
				direction: "Desc",
			},
			pagination: SearchPage {
				limit: 50,
				offset: 0,
			},
		}
	}
}

impl wire::Op for SearchInput {
	const METHOD: &'static str = "query:search.files";
}

#[derive(Deserialize)]
struct SearchOutput {
	total_found: u64,
	total_is_exact: bool,
}

/// Mirrors `sd_core::ops::files::query::FileSidecarsInput`.
#[derive(Serialize)]
struct SidecarsInput {
	path: wire::SdPath,
}

impl wire::Op for SidecarsInput {
	const METHOD: &'static str = "query:files.sidecars";
}

#[derive(Deserialize)]
struct Sidecars {
	sidecars: Vec<Sidecar>,
}

#[derive(Deserialize)]
struct Sidecar {
	kind: String,
	variant: String,
	format: String,
}
