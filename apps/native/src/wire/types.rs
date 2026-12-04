//! The daemon's wire shapes, as this app reads and writes them.
//!
//! The source of truth is sd-core: every type here mirrors a core op input,
//! op output, resource or constant, and carries only the fields this app
//! reads. Depending on the structs themselves would compile the whole core
//! into the app. Serde ignores fields a mirror leaves out, and every input
//! serializes to the JSON the core type would.
//!
//! sd-core compiles this file into `core/tests/native_wire_test.rs`, which
//! encodes real core values and decodes them here, decodes the inputs here as
//! the core types, and checks each method name against core's `Wire`. A
//! change to a mirrored core type that breaks this app fails core CI. The
//! file imports nothing from this crate, so it compiles in both.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// An op input, and the daemon method it is sent under.
///
/// Core's `Wire` trait plays this part for core's own types. The mirrors
/// cannot implement it: core's impls name op inputs through associated types,
/// which rustc cannot rule out as overlapping with a type defined here.
pub trait Op: Serialize {
	const METHOD: &'static str;
}

/// Edge in physical pixels of the square slot every hot-tier tile is baked
/// into. Mirrors `sd_core::service::thumbs::TILE`.
pub const TILE: u32 = 384;

/// The focus group a window joins when it names none. Mirrors
/// `sd_core::ops::navigation::focus::DEFAULT_GROUP`.
pub const DEFAULT_GROUP: &str = "default";

/// The daemon's data directory when no instance is named: `~/.spacedrive`.
/// Mirrors `sd_core::config::default_data_dir` on desktop, without creating
/// the directory, which only the daemon should do.
pub fn default_data_dir() -> Option<PathBuf> {
	dirs::home_dir().map(|home| home.join(".spacedrive"))
}

/// The data directory a daemon instance owns. Mirrors
/// `sd_core::infra::daemon::addr::instance_data_dir`.
pub fn instance_data_dir(base: PathBuf, instance: Option<&str>) -> PathBuf {
	match instance {
		Some(name) => base.join("instances").join(name),
		None => base,
	}
}

/// The daemon events this app reacts to. Mirrors the resource variants of
/// `sd_core::infra::event::Event`; the subscription broker skips any other
/// variant, since it does not decode as this type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all_fields = "snake_case")]
pub enum Event {
	ResourceChanged {
		resource_type: String,
		resource: serde_json::Value,
		#[serde(default)]
		metadata: Option<serde_json::Value>,
	},
	ResourceChangedBatch {
		resource_type: String,
		resources: serde_json::Value,
		#[serde(default)]
		metadata: Option<serde_json::Value>,
	},
}

/// A path in the library. Mirrors `sd_core::domain::SdPath`. Only physical
/// paths are taken apart here; the other variants keep their fields as the
/// daemon sent them, so a path read from the daemon goes back to it intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SdPath {
	Physical {
		device_slug: String,
		path: PathBuf,
	},
	Cloud {
		service: String,
		identifier: String,
		path: String,
	},
	Content {
		content_id: Uuid,
	},
	Sidecar {
		content_id: Uuid,
		kind: serde_json::Value,
		variant: String,
		format: String,
	},
}

impl fmt::Display for SdPath {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Physical { device_slug, path } => {
				write!(f, "local://{}/{}", device_slug, path.display())
			}
			Self::Cloud {
				service,
				identifier,
				path,
			} => write!(f, "{service}://{identifier}/{path}"),
			Self::Content { content_id } => write!(f, "content://{content_id}"),
			Self::Sidecar {
				content_id,
				variant,
				format,
				..
			} => write!(f, "sidecar://{content_id}/{variant}.{format}"),
		}
	}
}

/// Mirrors `sd_core::domain::Tag`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
	pub id: Uuid,
	pub name: String,
	pub color: Option<String>,
}

/// Mirrors `sd_core::domain::File`.
#[derive(Debug, Clone, Deserialize)]
pub struct File {
	pub id: Uuid,
	pub sd_path: SdPath,
	pub tags: Vec<Tag>,
}

impl File {
	/// The resource type file rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "file";
}

/// The `core.status` query, whose input is empty.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CoreStatusQuery;

impl Op for CoreStatusQuery {
	const METHOD: &'static str = "query:core.status";
}

/// Mirrors `sd_core::ops::core::status::output::CoreStatus`.
#[derive(Debug, Clone, Deserialize)]
pub struct CoreStatus {
	pub device_info: DeviceInfo,
}

/// Mirrors `sd_core::ops::core::status::output::DeviceInfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceInfo {
	pub slug: String,
}

/// Mirrors `sd_core::ops::files::query::FileByIdQuery`. Answers
/// `Option<File>`.
#[derive(Debug, Clone, Serialize)]
pub struct FileByIdQuery {
	pub file_id: Uuid,
}

impl Op for FileByIdQuery {
	const METHOD: &'static str = "query:files.by_id";
}

/// Mirrors `sd_core::ops::files::query::LocalPathInput`.
#[derive(Debug, Clone, Serialize)]
pub struct LocalPathInput {
	pub path: SdPath,
}

impl Op for LocalPathInput {
	const METHOD: &'static str = "query:files.local_path";
}

/// Mirrors `sd_core::ops::files::query::LocalPathOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct LocalPathOutput {
	pub path: PathBuf,
}

/// Mirrors `sd_core::ops::navigation::get::NavigationFocusInput`.
#[derive(Debug, Clone, Serialize)]
pub struct NavigationFocusInput {
	pub group: Option<String>,
}

impl Op for NavigationFocusInput {
	const METHOD: &'static str = "query:navigation.focus";
}

/// Mirrors `sd_core::ops::navigation::get::NavigationFocusOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct NavigationFocusOutput {
	pub focus: NavigationFocus,
}

/// Mirrors `sd_core::ops::navigation::set::SetNavigationFocusInput`. The
/// preview publishes a scene's folder this way, as an explorer window would.
#[derive(Debug, Clone, Serialize)]
pub struct SetNavigationFocusInput {
	pub group: Option<String>,
	pub path: Option<SdPath>,
	pub search: Option<FileSearchInput>,
	pub library_id: Option<Uuid>,
	pub origin: Option<String>,
}

impl Op for SetNavigationFocusInput {
	const METHOD: &'static str = "action:navigation.set_focus.input";
}

/// Mirrors `sd_core::ops::libraries::list::ListLibrariesInput`. Answers
/// `Vec<LibraryInfo>`.
#[derive(Debug, Clone, Serialize)]
pub struct ListLibrariesInput {
	pub include_stats: bool,
}

impl Op for ListLibrariesInput {
	const METHOD: &'static str = "query:libraries.list";
}

/// Mirrors `sd_core::ops::libraries::list::LibraryInfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct LibraryInfo {
	pub id: Uuid,
	pub name: String,
}

/// Mirrors `sd_core::ops::sources::list::ListSourcesInput`. Answers
/// `Vec<SourceInfo>`.
#[derive(Debug, Clone, Serialize)]
pub struct ListSourcesInput {
	pub data_type: Option<String>,
	pub include_hidden: bool,
}

impl Op for ListSourcesInput {
	const METHOD: &'static str = "query:sources.list";
}

/// Mirrors `sd_core::ops::sources::list::SourceInfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct SourceInfo {
	pub id: Uuid,
	pub name: String,
	pub root: Option<String>,
}

/// Mirrors `sd_core::ops::navigation::NavigationFocus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigationFocus {
	pub group: String,
	pub path: Option<SdPath>,
	pub search: Option<FileSearchInput>,
	pub library_id: Option<Uuid>,
}

impl NavigationFocus {
	/// The resource type focus rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "navigation_focus";
}

/// The part of `sd_core::ops::search::FileSearchInput` a follower repeats
/// as a media listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSearchInput {
	pub query: String,
	pub scope: SearchScope,
	pub filters: SearchFilters,
}

/// Mirrors `sd_core::ops::search::SearchScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchScope {
	Library,
	Path { path: SdPath },
}

/// `sd_core::ops::search::SearchFilters`, carried as the daemon wrote it.
/// This app passes a search's filters on without reading them, and the
/// default, no filters, is an empty object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SearchFilters(pub serde_json::Map<String, serde_json::Value>);

/// Mirrors `sd_core::ops::search::media::MediaSearchInput`.
#[derive(Debug, Clone, Serialize)]
pub struct MediaSearchInput {
	pub query: String,
	pub scope: SearchScope,
	pub filters: SearchFilters,
	pub after: Option<MediaCursor>,
	pub limit: u32,
}

impl Op for MediaSearchInput {
	const METHOD: &'static str = "query:search.media";
}

/// Mirrors `sd_core::ops::search::media::MediaCursor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCursor {
	pub source: Uuid,
	pub directory: String,
	pub name: String,
}

/// Mirrors `sd_core::ops::search::media::MediaSearchOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct MediaSearchOutput {
	pub files: Vec<File>,
	pub next: Option<MediaCursor>,
	pub covered: bool,
}

/// Mirrors `sd_core::ops::tags::SearchTagsInput`.
#[derive(Debug, Clone, Serialize)]
pub struct SearchTagsInput {
	pub query: String,
	pub limit: Option<u32>,
}

impl Op for SearchTagsInput {
	const METHOD: &'static str = "query:tags.search";
}

/// Mirrors `sd_core::ops::tags::SearchTagsOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct SearchTagsOutput {
	pub tags: Vec<Tag>,
}

/// Mirrors `sd_core::ops::tags::TagTargets`, for the one form this app
/// sends: files by the uuid the volume index gave them.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "ids")]
pub enum TagTargets {
	File(Vec<Uuid>),
}

/// Mirrors `sd_core::ops::tags::ApplyTagsInput`.
#[derive(Debug, Clone, Serialize)]
pub struct ApplyTagsInput {
	pub targets: TagTargets,
	pub tag_ids: Vec<Uuid>,
}

impl Op for ApplyTagsInput {
	const METHOD: &'static str = "action:tags.apply.input";
}

/// Mirrors `sd_core::ops::tags::UnapplyTagsInput`.
#[derive(Debug, Clone, Serialize)]
pub struct UnapplyTagsInput {
	pub targets: TagTargets,
	pub tag_ids: Vec<Uuid>,
}

impl Op for UnapplyTagsInput {
	const METHOD: &'static str = "action:tags.unapply.input";
}

/// Mirrors `sd_core::ops::thumbs::request::ThumbRequestInput`.
#[derive(Debug, Clone, Serialize)]
pub struct ThumbRequestInput {
	pub paths: Vec<SdPath>,
}

impl Op for ThumbRequestInput {
	const METHOD: &'static str = "action:thumbs.request.input";
}

/// Mirrors `sd_core::ops::thumbs::request::ThumbRequestOutput`.
#[derive(Debug, Clone, Deserialize)]
pub struct ThumbRequestOutput {
	pub sources: Vec<ThumbSource>,
	pub tiles: Vec<Option<TileIdentity>>,
}

/// Mirrors `sd_core::ops::thumbs::request::ThumbSource`.
#[derive(Debug, Clone, Deserialize)]
pub struct ThumbSource {
	pub id: Uuid,
	pub cache_path: PathBuf,
}

/// Mirrors `sd_core::service::thumbs::TileIdentity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct TileIdentity {
	pub source_id: Uuid,
	pub uuid: Uuid,
	#[serde(deserialize_with = "u64_string")]
	pub version: u64,
}

/// Mirrors `sd_core::service::thumbs::Thumbnail`, the bake completion.
#[derive(Debug, Clone, Deserialize)]
pub struct Thumbnail {
	pub id: Uuid,
	pub ok: bool,
}

impl Thumbnail {
	/// The resource type bake completions are announced under.
	pub const RESOURCE_TYPE: &'static str = "thumbnail";
}

/// A u64 the daemon sends as a string, since a JSON number loses precision
/// in a browser past 2^53. A bare number is read too. Mirrors
/// `sd_core::infra::wire::u64_string`.
fn u64_string<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
	#[derive(Deserialize)]
	#[serde(untagged)]
	enum Text {
		Text(String),
		Number(u64),
	}

	match Text::deserialize(deserializer)? {
		Text::Text(text) => text.parse().map_err(serde::de::Error::custom),
		Text::Number(value) => Ok(value),
	}
}
