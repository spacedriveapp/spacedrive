//! Read a source's records without its writer.
//!
//! The arena is optional acceleration; these queries are the floor under it.
//! A retained source answers listings, lookups and name search straight from
//! its SQLite file, whether or not anything loaded an index for it, through
//! [`crate::source::SourceManager::open_read_only`] — which creates nothing,
//! migrates nothing, loads no [`crate::file::Ledger`], and cannot write.
//!
//! Name search preserves the arena's Unicode case-folded substring semantics
//! by folding titles in Rust over a keyset scan. That is the documented
//! baseline the reliability plan asks to benchmark a candidate index against;
//! SQLite's own `lower()` and `LIKE` fold ASCII only and would silently miss
//! case pairs outside it.

use std::collections::HashMap;

use crate::error::Result;
use crate::file::FileKind;
use crate::image::ImageFacet;
use crate::video::VideoFacet;
use sqlx::{FromRow, SqlitePool};
use uuid::Uuid;

/// One filesystem entry as the store retains it: identity, kind, name, its
/// source-relative path, the facet metadata, and content identity when
/// hashing has reached the bytes.
#[derive(Debug, Clone)]
pub struct FsEntry {
	pub uuid: Uuid,
	pub kind: FileKind,
	pub name: String,
	/// Relative to the source root. A directory carries its own path row; a
	/// file is addressed through its parent's row plus its name.
	pub relative_path: String,
	pub size: Option<i64>,
	/// Unix milliseconds, as the walk writes them.
	pub mtime_ms: Option<i64>,
	pub atime_ms: Option<i64>,
	pub created_ms: Option<i64>,
	pub is_hidden: bool,
	pub extension: Option<String>,
	pub link_target: Option<String>,
	pub inode: Option<i64>,
	pub mode: Option<i64>,
	pub uid: Option<i64>,
	pub gid: Option<i64>,
	pub content_uuid: Option<Uuid>,
	/// The two rungs of the content's hash ladder: the sampled hash every
	/// store keys the content by, and the integrity hash once every byte of
	/// this file has been read. The integrity hash is this file's own, never
	/// one inherited from another copy, so a deletion may trust it. Two
	/// stores agree on the sampled hash for the same bytes whatever rung each
	/// has reached, which the uuid does not promise, as it re-derives from
	/// the integrity hash when that lands.
	pub sampled_hash: Option<String>,
	pub integrity_hash: Option<String>,
	pub content_kind: Option<i64>,
	/// The extension kind id the identity phase stored, loaded extension or
	/// not; `content_kind` is then its parent.
	pub content_kind_name: Option<String>,
	pub content_error: Option<String>,
	/// The image facet, when the EXIF pass has read these bytes. A row
	/// keyed by other bytes than the record's current content is not
	/// here: it describes an image the file no longer is.
	pub image: Option<ImageFacet>,
}

impl FsEntry {
	/// The directory the entry sits in, relative to the source root; "" at
	/// the root. With the name, it is the entry's place in the order
	/// [`files_beneath`] reads in.
	pub fn directory(&self) -> &str {
		self.relative_path
			.rsplit_once('/')
			.map_or("", |(directory, _)| directory)
	}
}

/// The image facet's columns, over the alias `i`, in the order
/// [`ImageFacet`] is read in.
macro_rules! image_columns {
	() => {
		"i.record_uuid IS NOT NULL AS has_image, i.width AS image_width, \
		 i.height AS image_height, i.date_taken AS date_taken, i.latitude AS latitude, \
		 i.longitude AS longitude, i.camera_make AS camera_make, i.camera_model AS camera_model, \
		 i.lens_model AS lens_model, i.focal_length AS focal_length, i.aperture AS aperture, \
		 i.shutter_speed AS shutter_speed, i.iso AS iso, i.orientation AS orientation, \
		 i.color_space AS color_space, i.color_profile AS color_profile, \
		 i.bit_depth AS bit_depth, i.artist AS artist, i.copyright AS copyright, \
		 i.description AS description"
	};
}

/// The video facet's columns, over the alias `v`.
macro_rules! video_columns {
	() => {
		"v.record_uuid IS NOT NULL AS has_video, v.duration_seconds AS video_duration, \
		 v.width AS video_width, v.height AS video_height, v.codec AS video_codec"
	};
}

/// Every column [`FsEntry`] is built from, over the aliases `r` (the record),
/// `own` and `parent` (its own and its parent's `directory_path` rows), `f`,
/// `c` and `i`. A directory's path comes from its own row; a file's from its
/// parent's row plus its title, and a root-level entry from its title alone.
macro_rules! entry_columns {
	() => {
		concat!(
			"r.rowid AS rowid, r.uuid AS uuid, r.type AS kind, \
			 COALESCE(r.title, '') AS title, \
			 COALESCE(own.path, parent.path || '/' || r.title, COALESCE(r.title, '')) AS rel_path, \
			 f.size AS size, f.mtime AS mtime_ms, f.atime AS atime_ms, r.created_at AS created_ms, \
			 COALESCE(f.is_hidden, 0) AS is_hidden, f.extension AS extension, \
			 f.link_target AS link_target, f.inode AS inode, f.mode AS mode, f.uid AS uid, f.gid AS gid, \
			 f.content_error AS content_error, c.uuid AS content_uuid, \
			 c.sampled_hash AS sampled_hash, c.integrity_hash AS integrity_hash, c.kind AS content_kind, \
			 c.kind_name AS content_kind_name, ",
			image_columns!()
		)
	};
}

/// The image facet joined to the record whose bytes it was read from. The
/// facet is keyed by record but describes content, so a row the EXIF pass
/// wrote for bytes the file no longer holds joins as nothing, exactly as a
/// missing row does; the pass rewrites it once identification lands.
macro_rules! image_join {
	() => {
		"LEFT JOIN facet_image i ON i.record_uuid = r.uuid \
		 AND i.content_hash IS NOT NULL \
		 AND i.content_hash = COALESCE(c.sampled_hash, c.integrity_hash)"
	};
}

/// The video facet joined the same way as [`image_join!`], for
/// [`video_facets_for_records`] only.
macro_rules! video_join {
	() => {
		" LEFT JOIN facet_video v ON v.record_uuid = r.uuid \
		 AND v.content_hash IS NOT NULL \
		 AND v.content_hash = COALESCE(c.sampled_hash, c.integrity_hash)"
	};
}

const ENTRY_SELECT: &str = concat!(
	"SELECT ",
	entry_columns!(),
	" FROM record r \
	 LEFT JOIN directory_path own ON own.record_uuid = r.uuid \
	 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid \
	 LEFT JOIN facet_file f ON f.record_uuid = r.uuid \
	 LEFT JOIN content c ON c.id = r.content_id ",
	image_join!()
);

/// The same columns, driven from the directories: `CROSS JOIN` holds
/// `directory_path` as the outer loop, so rows arrive in its path index's
/// order and, within a directory, in the sibling index's title order.
const BENEATH_SELECT: &str = concat!(
	"SELECT ",
	entry_columns!(),
	" FROM directory_path parent \
	 CROSS JOIN record r ON r.parent_uuid = parent.record_uuid \
	 LEFT JOIN directory_path own ON own.record_uuid = r.uuid \
	 LEFT JOIN facet_file f ON f.record_uuid = r.uuid \
	 LEFT JOIN content c ON c.id = r.content_id ",
	image_join!()
);

#[derive(FromRow)]
struct EntryRow {
	rowid: i64,
	uuid: Uuid,
	kind: String,
	title: String,
	rel_path: String,
	size: Option<i64>,
	mtime_ms: Option<i64>,
	atime_ms: Option<i64>,
	created_ms: Option<i64>,
	is_hidden: i64,
	extension: Option<String>,
	link_target: Option<String>,
	inode: Option<i64>,
	mode: Option<i64>,
	uid: Option<i64>,
	gid: Option<i64>,
	content_error: Option<String>,
	content_uuid: Option<Uuid>,
	sampled_hash: Option<String>,
	integrity_hash: Option<String>,
	content_kind: Option<i64>,
	content_kind_name: Option<String>,
	#[sqlx(flatten)]
	image: ImageRow,
}

/// [`video_columns!`] as sqlx reads them.
#[derive(FromRow)]
struct VideoRow {
	has_video: bool,
	video_duration: Option<f64>,
	video_width: Option<i64>,
	video_height: Option<i64>,
	video_codec: Option<String>,
}

impl VideoRow {
	fn into_facet(self) -> Option<VideoFacet> {
		self.has_video.then_some(VideoFacet {
			duration_seconds: self.video_duration,
			width: self.video_width,
			height: self.video_height,
			codec: self.video_codec,
		})
	}
}

/// [`image_columns!`] as sqlx reads them; `has_image` tells a row with no
/// facet from a facet row whose every column is empty, which the pass writes
/// for a photo that carried no EXIF.
#[derive(FromRow)]
struct ImageRow {
	has_image: bool,
	image_width: Option<i64>,
	image_height: Option<i64>,
	date_taken: Option<String>,
	latitude: Option<f64>,
	longitude: Option<f64>,
	camera_make: Option<String>,
	camera_model: Option<String>,
	lens_model: Option<String>,
	focal_length: Option<String>,
	aperture: Option<String>,
	shutter_speed: Option<String>,
	iso: Option<i64>,
	orientation: Option<i64>,
	color_space: Option<String>,
	color_profile: Option<String>,
	bit_depth: Option<String>,
	artist: Option<String>,
	copyright: Option<String>,
	description: Option<String>,
}

impl ImageRow {
	fn into_facet(self) -> Option<ImageFacet> {
		if !self.has_image {
			return None;
		}
		Some(ImageFacet {
			width: self.image_width,
			height: self.image_height,
			date_taken: self.date_taken,
			latitude: self.latitude,
			longitude: self.longitude,
			camera_make: self.camera_make,
			camera_model: self.camera_model,
			lens_model: self.lens_model,
			focal_length: self.focal_length,
			aperture: self.aperture,
			shutter_speed: self.shutter_speed,
			iso: self.iso,
			orientation: self.orientation,
			color_space: self.color_space,
			color_profile: self.color_profile,
			bit_depth: self.bit_depth,
			artist: self.artist,
			copyright: self.copyright,
			description: self.description,
		})
	}
}

fn entry_from_row(row: EntryRow) -> Option<FsEntry> {
	// A row of another type in a filesystem store has no entry shape to give.
	let kind = FileKind::parse(&row.kind)?;
	Some(FsEntry {
		uuid: row.uuid,
		kind,
		name: row.title,
		relative_path: row.rel_path,
		size: row.size,
		mtime_ms: row.mtime_ms,
		atime_ms: row.atime_ms,
		created_ms: row.created_ms,
		is_hidden: row.is_hidden != 0,
		extension: row.extension,
		link_target: row.link_target,
		inode: row.inode,
		mode: row.mode,
		uid: row.uid,
		gid: row.gid,
		content_uuid: row.content_uuid,
		sampled_hash: row.sampled_hash,
		integrity_hash: row.integrity_hash,
		content_kind: row.content_kind,
		content_kind_name: row.content_kind_name,
		content_error: row.content_error,
		image: row.image.into_facet(),
	})
}

/// The image facet of each of `record_uuids` whose row describes its
/// current bytes, for a reader holding records from elsewhere (an arena)
/// that needs what only the facet knows. Records without a current row are
/// absent from the answer.
pub async fn image_facets_for_records(
	pool: &SqlitePool,
	record_uuids: &[Uuid],
) -> Result<Vec<(Uuid, ImageFacet)>> {
	let mut facets = Vec::new();
	// Bound each statement's parameter count well under SQLite's limit.
	for chunk in record_uuids.chunks(2_000) {
		let sql = format!(
			"SELECT r.uuid AS uuid, {} FROM record r \
			 LEFT JOIN content c ON c.id = r.content_id {} \
			 WHERE i.record_uuid IS NOT NULL AND r.uuid IN ({})",
			image_columns!(),
			image_join!(),
			vec!["?"; chunk.len()].join(", ")
		);
		let mut query = sqlx::query_as::<_, FacetRow>(&sql);
		for id in chunk {
			query = query.bind(*id);
		}
		facets.extend(
			query
				.fetch_all(pool)
				.await?
				.into_iter()
				.filter_map(|row| Some((row.uuid, row.image.into_facet()?))),
		);
	}
	Ok(facets)
}

/// The video facet of each of `record_uuids` whose row describes its
/// current bytes, the counterpart of [`image_facets_for_records`].
///
/// Kept out of the entry queries: a replica or retained copy written before
/// the facet had `content_hash` opens read-only and is never given the
/// column, so joining it there would fail every listing of that copy. Here
/// the failure is the caller's to skip.
pub async fn video_facets_for_records(
	pool: &SqlitePool,
	record_uuids: &[Uuid],
) -> Result<Vec<(Uuid, VideoFacet)>> {
	let mut facets = Vec::new();
	for chunk in record_uuids.chunks(2_000) {
		let sql = format!(
			"SELECT r.uuid AS uuid, {} FROM record r \
			 LEFT JOIN content c ON c.id = r.content_id {} \
			 WHERE v.record_uuid IS NOT NULL AND r.uuid IN ({})",
			video_columns!(),
			video_join!(),
			vec!["?"; chunk.len()].join(", ")
		);
		let mut query = sqlx::query_as::<_, VideoFacetRow>(&sql);
		for id in chunk {
			query = query.bind(*id);
		}
		facets.extend(
			query
				.fetch_all(pool)
				.await?
				.into_iter()
				.filter_map(|row| Some((row.uuid, row.video.into_facet()?))),
		);
	}
	Ok(facets)
}

#[derive(FromRow)]
struct VideoFacetRow {
	uuid: Uuid,
	#[sqlx(flatten)]
	video: VideoRow,
}

#[derive(FromRow)]
struct FacetRow {
	uuid: Uuid,
	#[sqlx(flatten)]
	image: ImageRow,
}

/// File counts per content kind and kind name, from the content rows records
/// point at. Kinds are the store's integers; the caller owns the enum
/// mapping. The name is an extension kind's id, `None` for a built-in kind,
/// so a `raw` photo counts under its own name and not under `image`.
pub async fn content_kind_counts(pool: &SqlitePool) -> Result<Vec<(i64, Option<String>, i64)>> {
	Ok(sqlx::query_as(
		"SELECT c.kind, c.kind_name, COUNT(*) FROM record r JOIN content c ON c.id = r.content_id
			 WHERE c.kind IS NOT NULL GROUP BY c.kind, c.kind_name",
	)
	.fetch_all(pool)
	.await?)
}

/// A record's content row, as a file listing presents it.
#[derive(Debug, Clone, FromRow)]
pub struct RecordContent {
	pub record_uuid: Uuid,
	pub content_uuid: Uuid,
	pub sampled_hash: Option<String>,
	pub integrity_hash: Option<String>,
	pub size: Option<i64>,
	pub kind: Option<i64>,
	pub kind_name: Option<String>,
	/// How many records in this store hold the same content.
	pub copies: i64,
	/// When the store first recorded the file, in Unix milliseconds.
	pub indexed_ms: Option<i64>,
}

/// The content rows of a batch of records, by record uuid. Only records with
/// identified content answer; the rest keep whatever the caller derived from
/// the name.
pub async fn contents_for_records(
	pool: &SqlitePool,
	record_uuids: &[Uuid],
) -> Result<Vec<RecordContent>> {
	if record_uuids.is_empty() {
		return Ok(Vec::new());
	}
	let sql = format!(
		"SELECT r.uuid AS record_uuid, c.uuid AS content_uuid, c.sampled_hash, c.integrity_hash,
				c.size, c.kind, c.kind_name,
				(SELECT COUNT(*) FROM record o WHERE o.content_id = c.id) AS copies,
				CAST(strftime('%s', r.indexed_at) AS INTEGER) * 1000 AS indexed_ms
			 FROM record r JOIN content c ON c.id = r.content_id
			 WHERE r.uuid IN ({})",
		vec!["?"; record_uuids.len()].join(", ")
	);
	let mut query = sqlx::query_as::<_, RecordContent>(&sql);
	for id in record_uuids {
		query = query.bind(*id);
	}
	Ok(query.fetch_all(pool).await?)
}

/// The record at a source-relative path.
///
/// Two probes and no tree walk, which is what keeping paths on directories
/// buys. A directory answers from its own row. A file is its parent's
/// directory row plus its name, so `a/b/c/d.png` is one lookup for `a/b/c`
/// and one for `d.png` beneath it.
pub async fn resolve_path(pool: &SqlitePool, path: &str) -> Result<Option<Uuid>> {
	let directory: Option<(Uuid,)> =
		sqlx::query_as("SELECT record_uuid FROM directory_path WHERE path = ?")
			.bind(path)
			.fetch_optional(pool)
			.await?;
	if let Some((uuid,)) = directory {
		return Ok(Some(uuid));
	}

	let found: Option<(Uuid,)> = match path.rsplit_once('/') {
		Some((parent, name)) => {
			sqlx::query_as(
				"SELECT r.uuid FROM record r
				   JOIN directory_path d ON d.record_uuid = r.parent_uuid
				  WHERE d.path = ? AND r.title = ?",
			)
			.bind(parent)
			.bind(name)
			.fetch_optional(pool)
			.await?
		}
		// Directly under the source root, which has no directory row.
		None => {
			sqlx::query_as("SELECT uuid FROM record WHERE parent_uuid IS NULL AND title = ?")
				.bind(path)
				.fetch_optional(pool)
				.await?
		}
	};

	Ok(found.map(|(uuid,)| uuid))
}

/// One entry by its record uuid.
pub async fn entry_by_uuid(pool: &SqlitePool, uuid: Uuid) -> Result<Option<FsEntry>> {
	let sql = format!("{ENTRY_SELECT} WHERE r.uuid = ?");
	let row: Option<EntryRow> = sqlx::query_as(&sql).bind(uuid).fetch_optional(pool).await?;
	Ok(row.and_then(entry_from_row))
}

/// One entry by its source-relative path.
pub async fn entry_by_path(pool: &SqlitePool, path: &str) -> Result<Option<FsEntry>> {
	match resolve_path(pool, path).await? {
		Some(uuid) => entry_by_uuid(pool, uuid).await,
		None => Ok(None),
	}
}

/// Entries for a batch of record uuids, in no particular order. Chunked under
/// SQLite's bind limit; callers that care about order re-map by uuid.
pub async fn entries_by_uuids(pool: &SqlitePool, uuids: &[Uuid]) -> Result<Vec<FsEntry>> {
	let mut entries = Vec::with_capacity(uuids.len());
	for chunk in uuids.chunks(400) {
		let placeholders = vec!["?"; chunk.len()].join(", ");
		let sql = format!("{ENTRY_SELECT} WHERE r.uuid IN ({placeholders})");
		let mut query = sqlx::query_as::<_, EntryRow>(&sql);
		for uuid in chunk {
			query = query.bind(uuid);
		}
		entries.extend(
			query
				.fetch_all(pool)
				.await?
				.into_iter()
				.filter_map(entry_from_row),
		);
	}
	Ok(entries)
}

/// Direct children of a directory, by the parent's record uuid; `None` lists
/// the source root. Ordered by name for a stable listing.
pub async fn children_of(
	pool: &SqlitePool,
	parent: Option<Uuid>,
	include_hidden: bool,
) -> Result<Vec<FsEntry>> {
	let mut sql = format!(
		"{ENTRY_SELECT} WHERE ((?1 IS NULL AND r.parent_uuid IS NULL) OR r.parent_uuid = ?1)"
	);
	if !include_hidden {
		sql.push_str(" AND COALESCE(f.is_hidden, 0) != 1");
	}
	sql.push_str(" ORDER BY title");

	let rows: Vec<EntryRow> = sqlx::query_as(&sql).bind(parent).fetch_all(pool).await?;
	Ok(rows.into_iter().filter_map(entry_from_row).collect())
}

/// Where a page of [`files_beneath`] starts, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start<'a> {
	/// At the first file.
	First,
	/// After the file named `name` in `directory`, "" for the source root.
	After { directory: &'a str, name: &'a str },
	/// Past the files directly under the source root, at the first directory.
	/// A reader merging stores lands here when its position falls between a
	/// store's root-level files and its directories.
	Directories,
}

/// Which record kinds a read beneath a directory takes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kinds {
	/// Files alone, which is what a listing of what a folder holds wants.
	Files,
	/// Files, directories and symlinks, each in its place in the same order,
	/// for a reader that has to know what a path is as well as that it is.
	All,
}

/// Up to `limit` files beneath the directory at `scope` (source-relative, ""
/// for the source root) at any depth, in the order of their directory's path
/// and then their name, from `start`. Files directly under the source root
/// have no directory row and come first, as directory "".
///
/// The order is the one the `directory_path` path index and each directory's
/// sibling index already keep, so a page reads its own rows and stops rather
/// than sorting the subtree, and the next page resumes from the last row.
/// Only files with an extension in `extensions` are read when it is given,
/// compared lowercase, and hidden files only when asked for.
pub async fn files_beneath(
	pool: &SqlitePool,
	scope: &str,
	start: Start<'_>,
	extensions: Option<&[String]>,
	include_hidden: bool,
	limit: usize,
) -> Result<Vec<FsEntry>> {
	if extensions.is_some_and(<[String]>::is_empty) {
		return Ok(Vec::new());
	}
	beneath(
		pool,
		scope,
		start,
		extensions,
		include_hidden,
		Kinds::Files,
		limit,
	)
	.await
}

/// [`files_beneath`] for every kind of record: directories and symlinks come
/// out in their place among the files, so a reader walking two trees against
/// each other meets a directory on one side where the other has a file.
pub async fn entries_beneath(
	pool: &SqlitePool,
	scope: &str,
	start: Start<'_>,
	include_hidden: bool,
	limit: usize,
) -> Result<Vec<FsEntry>> {
	beneath(pool, scope, start, None, include_hidden, Kinds::All, limit).await
}

async fn beneath(
	pool: &SqlitePool,
	scope: &str,
	start: Start<'_>,
	extensions: Option<&[String]>,
	include_hidden: bool,
	kinds: Kinds,
	limit: usize,
) -> Result<Vec<FsEntry>> {
	if limit == 0 {
		return Ok(Vec::new());
	}
	let mut entries = Vec::new();
	for statement in beneath_statements(scope, start, extensions, include_hidden, kinds) {
		let mut query = sqlx::query_as::<_, EntryRow>(&statement.sql);
		for value in &statement.binds {
			query = query.bind(value);
		}
		let rows = query
			.bind((limit - entries.len()) as i64)
			.fetch_all(pool)
			.await?;
		entries.extend(rows.into_iter().filter_map(entry_from_row));
		if entries.len() >= limit {
			break;
		}
	}
	Ok(entries)
}

/// Which of `contents`, by sampled hash, some file beneath the directory at
/// `scope` holds, "" for the whole source, each with the integrity hashes
/// the content rows for that sampled hash carry: `None` for the candidate
/// row, whose files have not been read in full, one entry per confirmed row.
/// Answered from the content and record indexes a chunk at a time, so asking
/// about a page of files costs a page of lookups rather than a read of the
/// store.
pub async fn contents_beneath(
	pool: &SqlitePool,
	contents: &[String],
	scope: &str,
) -> Result<HashMap<String, Vec<Option<String>>>> {
	let mut present: HashMap<String, Vec<Option<String>>> = HashMap::new();
	for chunk in contents.chunks(LOOKUP_CHUNK) {
		let statement = contents_statement(chunk.len(), scope);
		let mut query = sqlx::query_as::<_, (String, Option<String>)>(&statement.sql);
		for content in chunk {
			query = query.bind(content);
		}
		for value in &statement.binds {
			query = query.bind(value);
		}
		for (sampled, integrity) in query.fetch_all(pool).await? {
			present.entry(sampled).or_default().push(integrity);
		}
	}
	Ok(present)
}

/// One file beneath the directory at `scope` for each content row among
/// `contents`, by sampled hash, that some file there holds. Every file on a
/// row is believed to hold the same bytes, so reading one of them in full
/// speaks for the row; a sampled hash with a candidate row and a confirmed
/// row answers with one file from each.
pub async fn holders_beneath(
	pool: &SqlitePool,
	contents: &[String],
	scope: &str,
) -> Result<Vec<FsEntry>> {
	let mut holders = Vec::new();
	for chunk in contents.chunks(LOOKUP_CHUNK) {
		let statement = holders_statement(chunk.len(), scope);
		let mut query = sqlx::query_as::<_, EntryRow>(&statement.sql);
		for content in chunk {
			query = query.bind(content);
		}
		for value in &statement.binds {
			query = query.bind(value);
		}
		holders.extend(
			query
				.fetch_all(pool)
				.await?
				.into_iter()
				.filter_map(entry_from_row),
		);
	}
	Ok(holders)
}

/// How many records in the store hold each of `contents`, by sampled hash.
/// Summed across every store, one holder means a file is the last copy of
/// its bytes anywhere.
pub async fn content_holders(
	pool: &SqlitePool,
	contents: &[String],
) -> Result<HashMap<String, i64>> {
	let mut holders = HashMap::new();
	for chunk in contents.chunks(LOOKUP_CHUNK) {
		let sql = format!(
			"SELECT c.sampled_hash, COUNT(*) FROM content c \
			 JOIN record r ON r.content_id = c.id \
			 WHERE c.sampled_hash IN ({}) GROUP BY c.sampled_hash",
			vec!["?"; chunk.len()].join(", ")
		);
		let mut query = sqlx::query_as::<_, (String, i64)>(&sql);
		for content in chunk {
			query = query.bind(content);
		}
		holders.extend(query.fetch_all(pool).await?);
	}
	Ok(holders)
}

/// The sampled hashes of contents that more than one file beneath the
/// directory at `scope` holds, "" for the whole source, of at least
/// `min_size` bytes. Grouped by sampled hash across candidate and confirmed
/// rows, so a verified copy and an unverified one of the same bytes count as
/// a pair; whoever acts on the pair reads the unverified side before trusting
/// it. One pass over the content and record indexes.
pub async fn duplicated_contents_beneath(
	pool: &SqlitePool,
	scope: &str,
	min_size: i64,
) -> Result<Vec<String>> {
	let (mut conditions, binds) = beneath_scope(scope);
	conditions.insert(0, "c.sampled_hash IS NOT NULL".to_string());
	conditions.insert(1, "COALESCE(c.size, 0) >= ?".to_string());
	let sql = format!(
		"SELECT c.sampled_hash FROM content c \
		 JOIN record r ON r.content_id = c.id \
		 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid \
		 WHERE {} GROUP BY c.sampled_hash HAVING COUNT(*) > 1",
		conditions.join(" AND ")
	);
	let mut query = sqlx::query_scalar::<_, String>(&sql).bind(min_size);
	for value in &binds {
		query = query.bind(value);
	}
	Ok(query.fetch_all(pool).await?)
}

/// Every file beneath the directory at `scope` holding one of `contents`,
/// by sampled hash, as entries. [`holders_beneath`] answers with one file
/// per content; this answers with all of them.
pub async fn copies_beneath(
	pool: &SqlitePool,
	contents: &[String],
	scope: &str,
) -> Result<Vec<FsEntry>> {
	let mut copies = Vec::new();
	for chunk in contents.chunks(LOOKUP_CHUNK) {
		let (mut conditions, binds) = beneath_scope(scope);
		conditions.insert(
			0,
			format!("c.sampled_hash IN ({})", vec!["?"; chunk.len()].join(", ")),
		);
		let sql = format!(
			"{ENTRY_SELECT} WHERE r.rowid IN (\
			 SELECT r.rowid FROM content c \
			 JOIN record r ON r.content_id = c.id \
			 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid \
			 WHERE {})",
			conditions.join(" AND ")
		);
		let mut query = sqlx::query_as::<_, EntryRow>(&sql);
		for content in chunk {
			query = query.bind(content);
		}
		for value in &binds {
			query = query.bind(value);
		}
		let rows = query.fetch_all(pool).await?;
		copies.extend(rows.into_iter().filter_map(entry_from_row));
	}
	Ok(copies)
}

/// How many tag assertions stand on records beneath the directory at
/// `scope`, "" for the whole source. What a move off the volume would leave
/// behind, since assertions belong to the records of the store they are in.
pub async fn assertions_beneath(pool: &SqlitePool, scope: &str) -> Result<i64> {
	let (mut conditions, binds) = beneath_scope(scope);
	conditions.insert(0, "t.asserted = 1".to_string());
	let sql = format!(
		"SELECT COUNT(*) FROM tag_assertion t \
		 JOIN record r ON r.uuid = t.record_uuid \
		 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid \
		 WHERE {}",
		conditions.join(" AND ")
	);
	let mut query = sqlx::query_scalar::<_, i64>(&sql);
	for value in &binds {
		query = query.bind(value);
	}
	Ok(query.fetch_one(pool).await?)
}

/// Sampled hashes one content lookup asks about, under SQLite's bind limit.
const LOOKUP_CHUNK: usize = 400;

/// The content rows among `count` sampled hashes that a file beneath `scope`
/// points at, with their integrity hashes.
fn contents_statement(count: usize, scope: &str) -> Statement {
	let (mut conditions, binds) = beneath_scope(scope);
	conditions.insert(
		0,
		format!("c.sampled_hash IN ({})", vec!["?"; count].join(", ")),
	);
	Statement {
		sql: format!(
			"SELECT DISTINCT c.sampled_hash, c.integrity_hash FROM content c \
			 JOIN record r ON r.content_id = c.id \
			 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid \
			 WHERE {}",
			conditions.join(" AND ")
		),
		binds,
	}
}

/// The first file beneath `scope` pointing at each content row among `count`
/// sampled hashes, as an entry.
fn holders_statement(count: usize, scope: &str) -> Statement {
	let (mut conditions, binds) = beneath_scope(scope);
	conditions.insert(
		0,
		format!("c.sampled_hash IN ({})", vec!["?"; count].join(", ")),
	);
	Statement {
		sql: format!(
			"{ENTRY_SELECT} WHERE r.rowid IN (\
			 SELECT MIN(r.rowid) FROM content c \
			 JOIN record r ON r.content_id = c.id \
			 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid \
			 WHERE {} GROUP BY c.id)",
			conditions.join(" AND ")
		),
		binds,
	}
}

/// One statement of a [`files_beneath`] page: its SQL, ending in `LIMIT ?`,
/// and the text it binds before the limit, in order.
struct Statement {
	sql: String,
	binds: Vec<String>,
}

/// The terms over `parent.path` that hold a query to the directory at `scope`
/// and everything beneath it, with their binds; none for the whole source.
/// `[scope, scope + "0")` holds the scope and its descendants, since '0' is
/// the byte after '/'. It also holds siblings that only share the prefix,
/// like "scope-2", which the second term drops.
fn beneath_scope(scope: &str) -> (Vec<String>, Vec<String>) {
	if scope.is_empty() {
		return (Vec::new(), Vec::new());
	}
	(
		vec![
			"parent.path < ?".to_string(),
			"(parent.path = ? OR parent.path >= ?)".to_string(),
		],
		vec![format!("{scope}0"), scope.to_string(), format!("{scope}/")],
	)
}

/// The statements a page runs in turn: the files directly under the source
/// root, when the scope is the root and the page has not moved past them,
/// then the files in directories.
fn beneath_statements(
	scope: &str,
	start: Start<'_>,
	extensions: Option<&[String]>,
	include_hidden: bool,
	kinds: Kinds,
) -> Vec<Statement> {
	// `+` keeps the type term off `idx_record_type`, which would drive the
	// scan from every file in the store and sort them.
	let mut shared = vec![match kinds {
		Kinds::Files => "+r.type = 'file'".to_string(),
		Kinds::All => "+r.type IN ('file', 'directory', 'symlink')".to_string(),
	}];
	let mut shared_binds = Vec::new();
	if !include_hidden {
		shared.push("COALESCE(f.is_hidden, 0) != 1".to_string());
	}
	if let Some(extensions) = extensions {
		shared.push(format!(
			"lower(f.extension) IN ({})",
			vec!["?"; extensions.len()].join(", ")
		));
		shared_binds.extend(extensions.iter().cloned());
	}

	let mut statements = Vec::new();

	let root_files = match start {
		Start::First => Some(None),
		Start::After {
			directory: "",
			name,
		} => Some(Some(name)),
		Start::After { .. } | Start::Directories => None,
	};
	if let (true, Some(after_name)) = (scope.is_empty(), root_files) {
		let mut conditions = vec!["r.parent_uuid IS NULL".to_string()];
		conditions.extend(shared.iter().cloned());
		let mut binds = shared_binds.clone();
		if let Some(name) = after_name {
			conditions.push("r.title > ?".to_string());
			binds.push(name.to_string());
		}
		statements.push(Statement {
			sql: format!(
				"{ENTRY_SELECT} WHERE {} ORDER BY r.title LIMIT ?",
				conditions.join(" AND ")
			),
			binds,
		});
	}

	let (mut conditions, mut binds) = beneath_scope(scope);
	match start {
		Start::After { directory, name } if !directory.is_empty() => {
			conditions.push("parent.path >= ?".to_string());
			binds.push(directory.to_string());
			// With the path at or past the cursor's directory, a later
			// directory passes whatever the name, and the cursor's own
			// directory needs a later name.
			conditions.push("(parent.path > ? OR r.title > ?)".to_string());
			binds.push(directory.to_string());
			binds.push(name.to_string());
		}
		_ if !scope.is_empty() => {
			conditions.push("parent.path >= ?".to_string());
			binds.push(scope.to_string());
		}
		_ => {}
	}
	conditions.extend(shared);
	binds.extend(shared_binds);
	statements.push(Statement {
		sql: format!(
			"{BENEATH_SELECT} WHERE {} ORDER BY parent.path, r.title LIMIT ?",
			conditions.join(" AND ")
		),
		binds,
	});

	statements
}

/// What a title search returns: the hydrated matches up to the cap, and the
/// exact total past it. The total keeps counting after hydration stops, so a
/// capped page still reports how much it stands for.
#[derive(Debug)]
pub struct TitleMatches {
	pub entries: Vec<FsEntry>,
	pub total: u64,
	pub truncated: bool,
}

/// How many rows one scan batch carries. Large enough that a millions-row
/// store is a few hundred round trips, small enough that a batch is cheap.
const SCAN_BATCH: i64 = 10_000;

/// One page of every filesystem entry in the store, ordered by rowid.
/// Feed the returned high-water mark back in to continue; fewer rows than
/// `limit` means the scan is done. This is what rebuilding an arena from a
/// delivered database walks.
pub async fn all_entries_page(
	pool: &SqlitePool,
	after_rowid: i64,
	limit: usize,
) -> Result<(Vec<FsEntry>, i64)> {
	let sql = format!("{ENTRY_SELECT} WHERE r.rowid > ? ORDER BY r.rowid LIMIT ?");
	let rows: Vec<EntryRow> = sqlx::query_as(&sql)
		.bind(after_rowid)
		.bind(limit as i64)
		.fetch_all(pool)
		.await?;
	let last = rows.last().map(|row| row.rowid).unwrap_or(after_rowid);
	Ok((rows.into_iter().filter_map(entry_from_row).collect(), last))
}

/// What an arena rebuild needs from a row: identity, kind, path and the
/// facet metadata, without the content columns a listing also carries.
#[derive(Debug, Clone)]
pub struct RebuildEntry {
	pub uuid: Uuid,
	pub kind: FileKind,
	pub relative_path: String,
	pub size: Option<i64>,
	pub mtime_ms: Option<i64>,
	pub atime_ms: Option<i64>,
	pub created_ms: Option<i64>,
	pub is_hidden: bool,
	pub link_target: Option<String>,
	pub inode: Option<i64>,
	pub mode: Option<i64>,
	pub uid: Option<i64>,
	pub gid: Option<i64>,
}

#[derive(FromRow)]
struct RebuildRow {
	rowid: i64,
	uuid: Uuid,
	kind: String,
	rel_path: String,
	size: Option<i64>,
	mtime_ms: Option<i64>,
	atime_ms: Option<i64>,
	created_ms: Option<i64>,
	is_hidden: i64,
	link_target: Option<String>,
	inode: Option<i64>,
	mode: Option<i64>,
	uid: Option<i64>,
	gid: Option<i64>,
}

/// A page of entries for rebuilding an arena, in rowid order after
/// `after_rowid`, with the last rowid read and whether more rows may follow.
///
/// A row of a kind this build does not know is skipped, so a full page can
/// hold fewer entries than `limit`. The flag says whether the page read
/// `limit` rows, which is the only safe end-of-store test.
///
/// The same rows [`all_entries_page`] returns, minus the content join and
/// its columns: a rebuild derives content kinds from extensions the way a
/// walk does, and the join plus six decoded columns per row were a third of
/// the time a million-record rebuild spent reading.
pub async fn rebuild_entries_page(
	pool: &SqlitePool,
	after_rowid: i64,
	limit: usize,
) -> Result<(Vec<RebuildEntry>, i64, bool)> {
	let rows: Vec<RebuildRow> = sqlx::query_as(
		"SELECT r.rowid AS rowid, r.uuid AS uuid, r.type AS kind, 		 COALESCE(own.path, parent.path || '/' || r.title, COALESCE(r.title, '')) AS rel_path, 		 f.size AS size, f.mtime AS mtime_ms, f.atime AS atime_ms, r.created_at AS created_ms, 		 COALESCE(f.is_hidden, 0) AS is_hidden, f.link_target AS link_target, 		 f.inode AS inode, f.mode AS mode, f.uid AS uid, f.gid AS gid 		 FROM record r 		 LEFT JOIN directory_path own ON own.record_uuid = r.uuid 		 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid 		 LEFT JOIN facet_file f ON f.record_uuid = r.uuid 		 WHERE r.rowid > ? ORDER BY r.rowid LIMIT ?",
	)
	.bind(after_rowid)
	.bind(limit as i64)
	.fetch_all(pool)
	.await?;
	let last = rows.last().map(|row| row.rowid).unwrap_or(after_rowid);
	let more = rows.len() >= limit;
	let entries = rows
		.into_iter()
		.filter_map(|row| {
			let kind = FileKind::parse(&row.kind)?;
			Some(RebuildEntry {
				uuid: row.uuid,
				kind,
				relative_path: row.rel_path,
				size: row.size,
				mtime_ms: row.mtime_ms,
				atime_ms: row.atime_ms,
				created_ms: row.created_ms,
				is_hidden: row.is_hidden != 0,
				link_target: row.link_target,
				inode: row.inode,
				mode: row.mode,
				uid: row.uid,
				gid: row.gid,
			})
		})
		.collect();
	Ok((entries, last, more))
}

/// Case-folded substring search over record titles.
///
/// Folding happens in Rust so the semantics match the arena's registry
/// exactly; the scan pages by rowid so memory stays bounded by the batch and
/// the matches, never by the store.
pub async fn search_titles(pool: &SqlitePool, needle: &str, cap: usize) -> Result<TitleMatches> {
	let needle = needle.to_lowercase();
	let mut matched: Vec<Uuid> = Vec::new();
	let mut total = 0u64;
	let mut after_rowid = 0i64;

	loop {
		let rows: Vec<(i64, Uuid, String)> = sqlx::query_as(
			"SELECT rowid, uuid, COALESCE(title, '') FROM record
			 WHERE rowid > ? ORDER BY rowid LIMIT ?",
		)
		.bind(after_rowid)
		.bind(SCAN_BATCH)
		.fetch_all(pool)
		.await?;

		let Some((last_rowid, _, _)) = rows.last() else {
			break;
		};
		after_rowid = *last_rowid;

		for (_, uuid, title) in &rows {
			if title.to_lowercase().contains(&needle) {
				total += 1;
				if matched.len() < cap {
					matched.push(*uuid);
				}
			}
		}

		if rows.len() < SCAN_BATCH as usize {
			break;
		}
	}

	let truncated = (matched.len() as u64) < total;
	let entries = entries_by_uuids(pool, &matched).await?;
	Ok(TitleMatches {
		entries,
		total,
		truncated,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::file::filesystem_schema;
	use crate::source::SourceManager;

	/// A row of an unknown kind leaves a full page short of entries, and
	/// reading on past it still reaches every later row.
	#[tokio::test]
	async fn a_skipped_row_does_not_end_a_rebuild_early() {
		let dir = tempfile::tempdir().expect("tempdir");
		let manager = SourceManager::new(dir.path().to_path_buf());
		manager
			.create("rebuild", &filesystem_schema())
			.await
			.expect("source created");
		let db = manager.open("rebuild").await.expect("open");
		for (title, kind) in [
			("a", "file"),
			("b", "mystery"),
			("c", "file"),
			("d", "file"),
		] {
			sqlx::query("INSERT INTO record (uuid, type, title) VALUES (?, ?, ?)")
				.bind(Uuid::now_v7())
				.bind(kind)
				.bind(title)
				.execute(db.pool())
				.await
				.expect("insert");
		}

		let mut read = Vec::new();
		let mut after = 0i64;
		loop {
			let (entries, last, more) = rebuild_entries_page(db.pool(), after, 2)
				.await
				.expect("page");
			read.extend(entries.into_iter().map(|entry| entry.relative_path));
			after = last;
			if !more {
				break;
			}
		}
		assert_eq!(read, ["a", "c", "d"]);
	}

	/// The steps of a query's plan, as SQLite describes them.
	async fn plan(
		pool: &SqlitePool,
		sql: &str,
		binds: &[String],
		limit: Option<i64>,
	) -> Vec<String> {
		let sql = format!("EXPLAIN QUERY PLAN {sql}");
		let mut query = sqlx::query_as::<_, (i64, i64, i64, String)>(&sql);
		for value in binds {
			query = query.bind(value);
		}
		if let Some(limit) = limit {
			query = query.bind(limit);
		}
		query
			.fetch_all(pool)
			.await
			.expect("plan")
			.into_iter()
			.map(|(_, _, _, detail)| detail)
			.collect()
	}

	/// Neither statement of a page sorts, and a content lookup never scans the
	/// records. A plan that sorted would read the whole subtree for every page,
	/// which is the cost the cursor exists to avoid. Plans depend on the schema
	/// alone, so an empty store answers.
	#[tokio::test]
	async fn reads_beneath_a_directory_follow_the_indexes() {
		let dir = tempfile::tempdir().expect("tempdir");
		let manager = SourceManager::new(dir.path().to_path_buf());
		manager
			.create("plan", &filesystem_schema())
			.await
			.expect("source created");
		let db = manager.open("plan").await.expect("open");
		let extensions = vec!["jpg".to_string(), "mov".to_string()];

		let pages = [
			("", Start::First),
			(
				"",
				Start::After {
					directory: "",
					name: "a.jpg",
				},
			),
			(
				"",
				Start::After {
					directory: "2019/trip",
					name: "b.jpg",
				},
			),
			("", Start::Directories),
			("2019", Start::First),
			(
				"2019",
				Start::After {
					directory: "2019/trip",
					name: "b.jpg",
				},
			),
		];
		for (scope, start) in pages {
			for statement in
				beneath_statements(scope, start, Some(&extensions), false, Kinds::Files)
					.into_iter()
					.chain(beneath_statements(scope, start, None, true, Kinds::All))
			{
				let steps = plan(db.pool(), &statement.sql, &statement.binds, Some(100)).await;
				assert!(
					!steps.iter().any(|step| step.contains("TEMP B-TREE")),
					"scope {scope:?} from {start:?} sorts: {steps:?}"
				);
			}
		}

		for statement in [contents_statement(1, "2019"), holders_statement(1, "2019")] {
			let mut binds = vec!["hash".to_string()];
			binds.extend(statement.binds);
			let steps = plan(db.pool(), &statement.sql, &binds, None).await;
			assert!(
				steps.iter().any(|step| step.contains("sampled_hash=?")),
				"a content lookup starts from the sampled hash index: {steps:?}"
			);
			assert!(
				!steps.iter().any(|step| step.starts_with("SCAN r")),
				"a content lookup never scans the records: {steps:?}"
			);
		}
	}
}
