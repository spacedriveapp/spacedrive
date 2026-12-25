//! The native app's wire mirrors against the core types they copy.
//!
//! `apps/native` keeps its own copies of the op inputs, outputs and constants
//! it uses, one file per domain under
//! `apps/native/crates/services/src/wire/`, so it can build without sd-core.
//! This test compiles that module as-is, encodes real core values and decodes
//! them as the mirrors, and decodes the mirrored inputs as the core types. A
//! core change that would break the app fails here, in core CI.

use std::path::PathBuf;

use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;

use sd_core::domain::addressing::{SdPath, SdPathBatch};
use sd_core::domain::content_identity::{ContentIdentity, ContentKind};
use sd_core::domain::device::OperatingSystem;
use sd_core::domain::file::{EntryKind, File};
use sd_core::domain::layout::{
	GroupType, ItemType, Layout, LayoutGroup, LayoutGroupWithItems, LayoutItem, SidebarLayout,
};
use sd_core::domain::media_data::{AudioMediaData, ImageMediaData, VideoMediaData};
use sd_core::domain::resource::Identifiable;
use sd_core::domain::sidecar::{SidecarFormat, SidecarKind, SidecarVariant};
use sd_core::domain::volume::{DiskType, MountType, Volume, VolumeFingerprint, VolumeType};
use sd_core::domain::{Device, Tag};
use sd_core::infra::job::handle::JobReceipt;
use sd_core::infra::job::types::JobId;
use sd_core::infra::wire::Wire;
use sd_core::ops::core::status::output::{
	CoreStatus, DeviceInfo, ServiceState, ServiceStatus, SystemInfo,
};
use sd_core::ops::devices::list::query::ListLibraryDevicesInput;
use sd_core::ops::files::copy::action::FileConflictResolution;
use sd_core::ops::files::copy::input::{CopyMethod, FileCopyInput};
use sd_core::ops::files::delete::input::{DeleteTargets, FileDeleteInput};
use sd_core::ops::files::query::{
	DirectoryListingInput, DirectoryListingOutput, DirectorySortBy, FileByIdQuery, LocalPathInput,
	LocalPathOutput,
};
use sd_core::ops::files::rename::input::FileRenameInput;
use sd_core::ops::layouts::{LayoutsListOutput, LayoutsListQueryInput, SidebarLayoutQueryInput};
use sd_core::ops::libraries::list::query::ListLibrariesInput;
use sd_core::ops::libraries::list::LibraryInfo;
use sd_core::ops::navigation::get::{NavigationFocusInput, NavigationFocusOutput};
use sd_core::ops::navigation::set::SetNavigationFocusInput;
use sd_core::ops::navigation::NavigationFocus;
use sd_core::ops::network::status::output::NetworkStatus;
use sd_core::ops::paths::{SystemFolder, SystemFoldersInput, SystemFoldersOutput};
use sd_core::ops::search::media::{MediaCursor, MediaSearchInput, MediaSearchOutput};
use sd_core::ops::search::{
	FileSearchInput, FileSearchOutput, PaginationInfo, PaginationOptions, SearchFacets,
	SearchFilters, SearchMode, SearchScope, SortDirection, SortField, SortOptions, TagFilter,
};
use sd_core::ops::sources::list::{ListSourcesInput, SourceInfo};
use sd_core::ops::tags::{
	ApplyTagsInput, ApplyTagsOutput, CreateTagInput, CreateTagOutput, SearchTagsInput,
	SearchTagsOutput, TagTargets, UnapplyTagsInput, UnapplyTagsOutput,
};
use sd_core::ops::thumbs::request::{ThumbRequestInput, ThumbRequestOutput, ThumbSource};
use sd_core::ops::volumes::{VolumeFilter, VolumeListOutput, VolumeListQueryInput};
use sd_core::service::thumbs::{Thumbnail, TileIdentity};
use sd_core::volume::backend::CloudServiceType;

#[allow(dead_code)]
#[path = "../../apps/native/crates/services/src/wire/mod.rs"]
mod native;

use native::Op;

/// Encode `value` as the daemon does and decode it as `T`.
fn decode<T: DeserializeOwned>(value: &impl Serialize) -> T {
	let json = serde_json::to_value(value).expect("encodes");
	serde_json::from_value(json.clone()).unwrap_or_else(|error| {
		panic!(
			"{} does not decode {json}: {error}",
			std::any::type_name::<T>()
		)
	})
}

fn physical(path: &str) -> SdPath {
	SdPath::Physical {
		device_slug: "laptop".to_string(),
		path: PathBuf::from(path),
	}
}

fn native_physical(path: &str) -> native::SdPath {
	native::SdPath::Physical {
		device_slug: "laptop".to_string(),
		path: PathBuf::from(path),
	}
}

/// Every form a path takes, as the daemon writes them. A variant added to
/// core stops this match compiling, so it cannot go untested here.
fn every_path() -> Vec<SdPath> {
	fn covered(path: &SdPath) {
		match path {
			SdPath::Physical { .. }
			| SdPath::Cloud { .. }
			| SdPath::Content { .. }
			| SdPath::Sidecar { .. } => {}
		}
	}

	let content_id = Uuid::new_v4();
	let paths = vec![
		physical("/photos/a.jpg"),
		SdPath::Cloud {
			service: CloudServiceType::S3,
			identifier: "bucket".to_string(),
			path: "photos/a.jpg".to_string(),
		},
		SdPath::Content { content_id },
		SdPath::Sidecar {
			content_id,
			kind: SidecarKind::Thumb,
			variant: SidecarVariant::new("grid@2x"),
			format: SidecarFormat::Webp,
		},
	];
	paths.iter().for_each(covered);
	paths
}

fn tag(name: &str) -> Tag {
	Tag {
		id: Uuid::new_v4(),
		path: format!("Places/{name}"),
		name: name.to_string(),
		color: Some("#3b82f6".to_string()),
		icon: Some("pin".to_string()),
	}
}

fn file(path: SdPath, tags: Vec<Tag>) -> File {
	let now = Utc::now();
	File {
		id: Uuid::new_v4(),
		sd_path: path,
		kind: EntryKind::File,
		name: "a".to_string(),
		extension: Some("jpg".to_string()),
		size: 42,
		content_identity: None,
		alternate_paths: Vec::new(),
		tags,
		image_media_data: None,
		video_media_data: None,
		audio_media_data: None,
		created_at: now,
		modified_at: now,
		accessed_at: None,
		content_kind: ContentKind::Image,
		content_kind_name: None,
		is_local: true,
		duration_seconds: None,
		thumbnail_path: None,
	}
}

fn filters() -> SearchFilters {
	SearchFilters {
		file_types: Some(vec!["jpg".to_string()]),
		tags: Some(TagFilter {
			include: vec![Uuid::new_v4()],
			exclude: Vec::new(),
		}),
		has_location: Some(true),
		..SearchFilters::default()
	}
}

/// A field the daemon writes as null and the app leaves out read the same.
fn without_nulls(value: serde_json::Value) -> serde_json::Value {
	use serde_json::Value;
	match value {
		Value::Object(map) => Value::Object(
			map.into_iter()
				.filter(|(_, value)| !value.is_null())
				.map(|(key, value)| (key, without_nulls(value)))
				.collect(),
		),
		Value::Array(items) => Value::Array(items.into_iter().map(without_nulls).collect()),
		other => other,
	}
}

/// Encode `native` as the app does, decode it as the core type `C`, and
/// encode that again: the daemon must read it as the app wrote it.
fn agree<N: Serialize, C: DeserializeOwned + Serialize>(native: &N) -> C {
	let core: C = decode(native);
	assert_eq!(
		without_nulls(serde_json::to_value(&core).unwrap()),
		without_nulls(serde_json::to_value(native).unwrap()),
		"{} reads {} differently",
		std::any::type_name::<C>(),
		std::any::type_name::<N>()
	);
	core
}

/// Encode `core`, decode it as the mirror `N` and encode that again: the
/// app must write back what the daemon wrote.
fn same<N: DeserializeOwned + Serialize>(core: &impl Serialize) -> N {
	let native: N = decode(core);
	assert_eq!(
		serde_json::to_value(&native).unwrap(),
		serde_json::to_value(core).unwrap(),
		"{} drops or changes a field",
		std::any::type_name::<N>()
	);
	native
}

fn assert_tag(native: &native::Tag, core: &Tag) {
	assert_eq!(native.id, core.id);
	assert_eq!(native.name, core.name);
	assert_eq!(native.color, core.color);
}

#[test]
fn constants_match() {
	assert_eq!(native::TILE, sd_core::service::thumbs::TILE);
	assert_eq!(
		native::DEFAULT_GROUP,
		sd_core::ops::navigation::focus::DEFAULT_GROUP
	);
	assert_eq!(native::File::RESOURCE_TYPE, File::resource_type());
	assert_eq!(native::Thumbnail::RESOURCE_TYPE, Thumbnail::RESOURCE_TYPE);
	assert_eq!(
		native::NavigationFocus::RESOURCE_TYPE,
		NavigationFocus::RESOURCE_TYPE
	);
}

/// Both resolve the data directory. Core's helper creates the directory it
/// names, so the comparison runs in a child process under a throwaway home.
/// Windows resolves the home folder without reading HOME, so it is skipped
/// there.
#[cfg(unix)]
#[test]
fn data_dirs_match() {
	let home = tempfile::tempdir().expect("temp home");
	let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
		.args(["data_dirs_match_in_child", "--exact", "--nocapture"])
		.env("HOME", home.path())
		.env(CHILD, "1")
		.status()
		.expect("child runs");
	assert!(status.success());
	assert!(home.path().join(".spacedrive").is_dir());
}

#[test]
fn instance_dirs_match() {
	let base = PathBuf::from("/data/spacedrive");
	for instance in [None, Some("smbtest")] {
		assert_eq!(
			native::instance_data_dir(base.clone(), instance),
			sd_core::infra::daemon::addr::instance_data_dir(base.clone(), instance)
		);
	}
}

/// Set on the child [`data_dirs_match`] starts.
const CHILD: &str = "SD_NATIVE_WIRE_TEST_CHILD";

#[cfg(unix)]
#[test]
fn data_dirs_match_in_child() {
	if std::env::var_os(CHILD).is_none() {
		return;
	}
	assert_eq!(
		native::default_data_dir(),
		Some(sd_core::config::default_data_dir().expect("core resolves a data dir"))
	);
}

#[test]
fn methods_match() {
	assert_eq!(
		<native::CoreStatusQuery as Op>::METHOD,
		<() as Wire>::METHOD
	);
	assert_eq!(
		<native::FileByIdQuery as Op>::METHOD,
		<FileByIdQuery as Wire>::METHOD
	);
	assert_eq!(
		<native::LocalPathInput as Op>::METHOD,
		<LocalPathInput as Wire>::METHOD
	);
	assert_eq!(
		<native::NavigationFocusInput as Op>::METHOD,
		<NavigationFocusInput as Wire>::METHOD
	);
	assert_eq!(
		<native::MediaSearchInput as Op>::METHOD,
		<MediaSearchInput as Wire>::METHOD
	);
	assert_eq!(
		<native::SearchTagsInput as Op>::METHOD,
		<SearchTagsInput as Wire>::METHOD
	);
	assert_eq!(
		<native::ApplyTagsInput as Op>::METHOD,
		<ApplyTagsInput as Wire>::METHOD
	);
	assert_eq!(
		<native::UnapplyTagsInput as Op>::METHOD,
		<UnapplyTagsInput as Wire>::METHOD
	);
	assert_eq!(
		<native::ThumbRequestInput as Op>::METHOD,
		<ThumbRequestInput as Wire>::METHOD
	);
	assert_eq!(
		<native::SetNavigationFocusInput as Op>::METHOD,
		<SetNavigationFocusInput as Wire>::METHOD
	);
	assert_eq!(
		<native::ListLibrariesInput as Op>::METHOD,
		<ListLibrariesInput as Wire>::METHOD
	);
	assert_eq!(
		<native::ListSourcesInput as Op>::METHOD,
		<ListSourcesInput as Wire>::METHOD
	);
	assert_eq!(
		<native::DirectoryListingInput as Op>::METHOD,
		<DirectoryListingInput as Wire>::METHOD
	);
	assert_eq!(
		<native::ListLibraryDevicesInput as Op>::METHOD,
		<ListLibraryDevicesInput as Wire>::METHOD
	);
	assert_eq!(
		<native::VolumeListQueryInput as Op>::METHOD,
		<VolumeListQueryInput as Wire>::METHOD
	);
	assert_eq!(
		<native::SearchFilesInput as Op>::METHOD,
		<FileSearchInput as Wire>::METHOD
	);
	assert_eq!(
		<native::SystemFoldersInput as Op>::METHOD,
		<SystemFoldersInput as Wire>::METHOD
	);
	assert_eq!(
		<native::LayoutsListQueryInput as Op>::METHOD,
		<LayoutsListQueryInput as Wire>::METHOD
	);
	assert_eq!(
		<native::SidebarLayoutQueryInput as Op>::METHOD,
		<SidebarLayoutQueryInput as Wire>::METHOD
	);
	assert_eq!(
		<native::FileRenameInput as Op>::METHOD,
		<FileRenameInput as Wire>::METHOD
	);
	assert_eq!(
		<native::FileDeleteInput as Op>::METHOD,
		<FileDeleteInput as Wire>::METHOD
	);
	assert_eq!(
		<native::FileCopyInput as Op>::METHOD,
		<FileCopyInput as Wire>::METHOD
	);
	assert_eq!(
		<native::CreateTagInput as Op>::METHOD,
		<CreateTagInput as Wire>::METHOD
	);
}

/// A path read from the daemon goes back to it unchanged, in every form.
#[test]
fn paths_survive_the_round_trip() {
	for path in every_path() {
		let mirrored: native::SdPath = decode(&path);
		assert_eq!(
			serde_json::to_value(&mirrored).unwrap(),
			serde_json::to_value(&path).unwrap()
		);
		if let (
			SdPath::Physical { device_slug, path },
			native::SdPath::Physical {
				device_slug: slug,
				path: native_path,
			},
		) = (&path, &mirrored)
		{
			assert_eq!((device_slug, path), (slug, native_path));
		}
	}
	let back: SdPath = decode(&native_physical("/photos/a.jpg"));
	assert_eq!(back, physical("/photos/a.jpg"));
	let content_id = Uuid::new_v4();
	let back: SdPath = decode(&native::SdPath::Content { content_id });
	assert_eq!(back, SdPath::Content { content_id });
}

#[test]
fn core_status_decodes() {
	let state = ServiceState {
		running: true,
		details: None,
	};
	let status = CoreStatus {
		version: "2.0.0".to_string(),
		built_at: "2026-12-03T00:00:00Z".to_string(),
		library_count: 0,
		device_info: DeviceInfo {
			id: Uuid::new_v4(),
			name: "Laptop".to_string(),
			slug: "laptop".to_string(),
			os: "macos".to_string(),
			hardware_model: None,
			created_at: Utc::now(),
		},
		libraries: Vec::new(),
		services: ServiceStatus {
			location_watcher: state.clone(),
			networking: state.clone(),
			volume_monitor: state.clone(),
			file_sharing: state,
		},
		network: NetworkStatus {
			running: true,
			node_id: None,
			addresses: Vec::new(),
			paired_devices: 0,
			connected_devices: 0,
			version: "2.0.0".to_string(),
			relay_url: None,
		},
		system: SystemInfo {
			uptime: None,
			data_directory: "default".to_string(),
			instance_name: None,
			current_library: None,
		},
		replication: Default::default(),
	};
	let mirrored: native::CoreStatus = decode(&status);
	assert_eq!(mirrored.device_info.slug, "laptop");

	let _: () = decode(&native::CoreStatusQuery);
}

#[test]
fn files_decode() {
	let tags = vec![tag("Beach"), tag("Home")];
	let core = file(physical("/photos/a.jpg"), tags.clone());
	let mirrored: native::File = decode(&core);
	assert_eq!(mirrored.id, core.id);
	assert_eq!(mirrored.sd_path, native_physical("/photos/a.jpg"));
	assert_eq!(mirrored.tags.len(), tags.len());
	for (native, core) in mirrored.tags.iter().zip(&tags) {
		assert_tag(native, core);
	}

	let found: Option<native::File> = decode(&Some(core));
	assert!(found.is_some());
	let none: Option<native::File> = decode(&None::<File>);
	assert!(none.is_none());

	let record = Uuid::new_v4();
	let query: FileByIdQuery = decode(&native::FileByIdQuery { file_id: record });
	assert_eq!(query.file_id, record);
}

#[test]
fn local_paths_decode() {
	let input: LocalPathInput = decode(&native::LocalPathInput {
		path: native_physical("/photos/a.jpg"),
	});
	assert_eq!(input.path, physical("/photos/a.jpg"));

	let output: native::LocalPathOutput = decode(&LocalPathOutput {
		path: PathBuf::from("/Volumes/laptop/photos/a.jpg"),
	});
	assert_eq!(output.path, PathBuf::from("/Volumes/laptop/photos/a.jpg"));
}

/// A paged listing request decodes as core's input, a request written
/// before paging existed still decodes with both fields absent, and a
/// page decodes with its cursor.
#[test]
fn directory_listings_decode() {
	let input: DirectoryListingInput = decode(&native::DirectoryListingInput {
		path: native_physical("/photos"),
		limit: Some(200),
		include_hidden: Some(false),
		sort_by: native::DirectorySortBy::DateTaken,
		folders_first: Some(true),
		overlay: None,
		offset: Some(400),
		after: Some("cursor".to_string()),
	});
	assert_eq!(input.path, physical("/photos"));
	assert_eq!(input.limit, Some(200));
	assert_eq!(input.sort_by, DirectorySortBy::DateTaken);
	assert_eq!(input.folders_first, Some(true));
	assert_eq!(input.offset, Some(400));
	assert_eq!(input.after.as_deref(), Some("cursor"));

	for (native_sort, core_sort) in [
		(native::DirectorySortBy::Name, DirectorySortBy::Name),
		(native::DirectorySortBy::Modified, DirectorySortBy::Modified),
		(native::DirectorySortBy::Size, DirectorySortBy::Size),
		(native::DirectorySortBy::Type, DirectorySortBy::Type),
		(
			native::DirectorySortBy::DateTaken,
			DirectorySortBy::DateTaken,
		),
	] {
		let back: DirectorySortBy = decode(&native_sort);
		assert_eq!(back, core_sort);
	}

	// What a caller from before paging sends: no offset, no after.
	let legacy: DirectoryListingInput = serde_json::from_value(serde_json::json!({
		"path": serde_json::to_value(physical("/photos")).unwrap(),
		"limit": 50,
		"include_hidden": false,
		"sort_by": "name",
		"folders_first": false,
	}))
	.expect("a request without paging fields decodes");
	assert_eq!(legacy.offset, None);
	assert_eq!(legacy.after, None);
	assert_eq!(legacy.overlay, None);

	let core = file(physical("/photos/a.jpg"), vec![tag("Beach")]);
	let page = DirectoryListingOutput {
		files: vec![core.clone()],
		total_count: 1_000_000,
		has_more: true,
		overlay: Vec::new(),
		awaiting_permission: false,
		next: Some("next-cursor".to_string()),
	};
	let mirrored: native::DirectoryListingOutput = decode(&page);
	assert_eq!(mirrored.files.len(), 1);
	assert_eq!(mirrored.files[0].id, core.id);
	assert_eq!(mirrored.total_count, 1_000_000);
	assert!(mirrored.has_more);
	assert!(!mirrored.awaiting_permission);
	assert_eq!(mirrored.next.as_deref(), Some("next-cursor"));
}

#[test]
fn navigation_focus_decodes() {
	let input: NavigationFocusInput = decode(&native::NavigationFocusInput {
		group: Some("second".to_string()),
	});
	assert_eq!(input.group.as_deref(), Some("second"));
	let input: NavigationFocusInput = decode(&native::NavigationFocusInput { group: None });
	assert_eq!(input.group, None);

	let library_id = Uuid::new_v4();
	let search = FileSearchInput {
		scope: SearchScope::Path {
			path: physical("/photos"),
		},
		filters: filters(),
		..FileSearchInput::simple("beach".to_string())
	};
	let focus = NavigationFocus {
		path: Some(physical("/photos")),
		search: Some(search.clone()),
		library_id: Some(library_id),
		origin: Some("window".to_string()),
		..NavigationFocus::empty("second".to_string())
	};
	let output: native::NavigationFocusOutput = decode(&NavigationFocusOutput {
		focus: focus.clone(),
	});
	let mirrored = output.focus;
	assert_eq!(mirrored.group, "second");
	assert_eq!(mirrored.path, Some(native_physical("/photos")));
	assert_eq!(mirrored.library_id, Some(library_id));
	let mirrored_search = mirrored.search.expect("search survives");
	assert_eq!(mirrored_search.query, "beach");
	assert_eq!(
		mirrored_search.scope,
		native::SearchScope::Path {
			path: native_physical("/photos"),
		}
	);

	// A follower repeats the search's scope and filters as a media listing,
	// which the daemon must read as the filters it published.
	let page: MediaSearchInput = decode(&native::MediaSearchInput {
		query: mirrored_search.query,
		scope: mirrored_search.scope,
		filters: mirrored_search.filters,
		after: None,
		limit: 2000,
	});
	assert_eq!(page.query, search.query);
	assert_eq!(page.scope, search.scope);
	assert_eq!(page.filters, search.filters);

	let empty: native::NavigationFocus = decode(&NavigationFocus::empty("default".to_string()));
	assert_eq!(empty.path, None);
	assert_eq!(empty.search, None);
}

/// The preview publishes a scene's folder the way an explorer window does.
#[test]
fn set_navigation_focus_decodes() {
	let library_id = Uuid::new_v4();
	let input: SetNavigationFocusInput = decode(&native::SetNavigationFocusInput {
		group: Some("preview".to_string()),
		path: Some(native_physical("/photos")),
		search: None,
		library_id: Some(library_id),
		origin: Some("preview".to_string()),
	});
	assert_eq!(input.group.as_deref(), Some("preview"));
	assert_eq!(input.path, Some(physical("/photos")));
	assert!(input.search.is_none());
	assert_eq!(input.library_id, Some(library_id));
	assert_eq!(input.origin.as_deref(), Some("preview"));
}

#[test]
fn library_and_source_lists_decode() {
	let input: ListLibrariesInput = decode(&native::ListLibrariesInput {
		include_stats: false,
	});
	assert!(!input.include_stats);
	let library_id = Uuid::new_v4();
	let libraries: Vec<native::LibraryInfo> = decode(&vec![LibraryInfo::new(
		library_id,
		"Demo".to_string(),
		PathBuf::from("/data/libraries/Demo.sdlibrary"),
		None,
	)]);
	assert_eq!(libraries[0].id, library_id);
	assert_eq!(libraries[0].name, "Demo");

	let input: ListSourcesInput = decode(&native::ListSourcesInput {
		data_type: None,
		include_hidden: true,
	});
	assert_eq!(input.data_type, None);
	assert!(input.include_hidden);
	let source_id = Uuid::new_v4();
	let source = SourceInfo {
		id: source_id,
		name: "demo".to_string(),
		data_type: "filesystem".to_string(),
		adapter_id: None,
		item_count: 0,
		last_synced: None,
		status: "idle".to_string(),
		root: Some("/photos".to_string()),
		volume_uuid: None,
		attached: true,
		volume_state: None,
		volume_type: None,
		total_bytes: None,
		last_seen_at: None,
		device_id: None,
		device_label: None,
		transfer: None,
		placement: None,
		store_path: None,
		settings: None,
		offline_copy: None,
		awaiting_permission: Vec::new(),
	};
	let sources: Vec<native::SourceInfo> = decode(&vec![source]);
	assert_eq!(sources[0].id, source_id);
	assert_eq!(sources[0].name, "demo");
	assert_eq!(sources[0].root.as_deref(), Some("/photos"));
}

#[test]
fn media_pages_decode() {
	let cursor = MediaCursor {
		source: Uuid::new_v4(),
		directory: "trips".to_string(),
		name: "a.jpg".to_string(),
	};
	let input: MediaSearchInput = decode(&native::MediaSearchInput {
		query: String::new(),
		scope: native::SearchScope::Path {
			path: native_physical("/photos"),
		},
		filters: native::SearchFilters::default(),
		after: Some(native::MediaCursor {
			source: cursor.source,
			directory: cursor.directory.clone(),
			name: cursor.name.clone(),
		}),
		limit: 2000,
	});
	assert_eq!(
		input.scope,
		SearchScope::Path {
			path: physical("/photos"),
		}
	);
	assert_eq!(input.filters, SearchFilters::default());
	assert_eq!(input.after, Some(cursor.clone()));
	assert_eq!(input.limit, 2000);

	let library: MediaSearchInput = decode(&native::MediaSearchInput {
		query: "beach".to_string(),
		scope: native::SearchScope::Library,
		filters: native::SearchFilters::default(),
		after: None,
		limit: 1,
	});
	assert_eq!(library.scope, SearchScope::Library);

	let core = file(physical("/photos/a.jpg"), vec![tag("Beach")]);
	let output: native::MediaSearchOutput = decode(&MediaSearchOutput {
		files: vec![core.clone()],
		next: Some(cursor.clone()),
		covered: true,
	});
	assert_eq!(output.files.len(), 1);
	assert_eq!(output.files[0].id, core.id);
	let next = output.next.expect("cursor survives");
	assert_eq!(
		(next.source, next.directory, next.name),
		(cursor.source, cursor.directory, cursor.name)
	);
	assert!(output.covered);
}

#[test]
fn tag_ops_decode() {
	let input: SearchTagsInput = decode(&native::SearchTagsInput {
		query: String::new(),
		limit: Some(500),
	});
	assert_eq!((input.query.as_str(), input.limit), ("", Some(500)));

	let tags = vec![tag("Beach"), tag("Home")];
	let output: native::SearchTagsOutput = decode(&SearchTagsOutput { tags: tags.clone() });
	for (native, core) in output.tags.iter().zip(&tags) {
		assert_tag(native, core);
	}

	let records = vec![Uuid::new_v4(), Uuid::new_v4()];
	let tag_ids = vec![Uuid::new_v4()];
	let apply: ApplyTagsInput = decode(&native::ApplyTagsInput {
		targets: native::TagTargets::File(records.clone()),
		tag_ids: tag_ids.clone(),
	});
	assert!(matches!(&apply.targets, TagTargets::File(ids) if *ids == records));
	assert_eq!(apply.tag_ids, tag_ids);
	apply.validate().expect("a valid apply");

	let unapply: UnapplyTagsInput = decode(&native::UnapplyTagsInput {
		targets: native::TagTargets::File(records.clone()),
		tag_ids: tag_ids.clone(),
	});
	assert!(matches!(&unapply.targets, TagTargets::File(ids) if *ids == records));
	assert_eq!(unapply.tag_ids, tag_ids);
}

#[test]
fn thumb_requests_decode() {
	let input: ThumbRequestInput = decode(&native::ThumbRequestInput {
		paths: vec![native_physical("/photos/a.jpg")],
	});
	assert_eq!(input.paths, vec![physical("/photos/a.jpg")]);

	let source = Uuid::new_v4();
	let tile = TileIdentity {
		source_id: source,
		uuid: Uuid::new_v4(),
		version: 9_128_471_848_072_465_123,
	};
	let output: native::ThumbRequestOutput = decode(&ThumbRequestOutput {
		sources: vec![ThumbSource {
			id: source,
			cache_path: PathBuf::from("/cache/a.pvcache"),
			tile_size: sd_core::service::thumbs::TILE,
		}],
		tiles: vec![Some(tile), None],
	});
	assert_eq!(output.sources.len(), 1);
	assert_eq!(output.sources[0].id, source);
	assert_eq!(
		output.sources[0].cache_path,
		PathBuf::from("/cache/a.pvcache")
	);
	assert_eq!(
		output.tiles,
		vec![
			Some(native::TileIdentity {
				source_id: tile.source_id,
				uuid: tile.uuid,
				version: tile.version,
			}),
			None,
		]
	);

	let baked = Thumbnail {
		id: Uuid::new_v4(),
		source_id: source,
		version: 7,
		ok: false,
	};
	let mirrored: Vec<native::Thumbnail> = decode(&vec![baked.clone()]);
	assert_eq!((mirrored[0].id, mirrored[0].ok), (baked.id, baked.ok));
}

#[test]
fn resource_events_decode() {
	use sd_core::infra::event::{Event, ResourceMetadata};

	let metadata = ResourceMetadata {
		no_merge_fields: vec!["tags".to_string()],
		alternate_ids: vec![Uuid::new_v4()],
		affected_paths: vec![physical("/photos/beach.jpg")],
	};
	let resource = serde_json::json!({ "id": Uuid::new_v4() });

	let single: native::Event = decode(&Event::ResourceChanged {
		resource_type: "file".to_string(),
		resource: resource.clone(),
		metadata: Some(metadata.clone()),
	});
	match single {
		native::Event::ResourceChanged {
			resource_type,
			resource: got,
			..
		} => {
			assert_eq!(resource_type, "file");
			assert_eq!(got, resource);
		}
		other => panic!("decoded as {other:?}"),
	}

	let batch: native::Event = decode(&Event::ResourceChangedBatch {
		resource_type: "file".to_string(),
		resources: serde_json::json!([resource.clone()]),
		metadata: Some(metadata),
	});
	match batch {
		native::Event::ResourceChangedBatch {
			resource_type,
			resources,
			..
		} => {
			assert_eq!(resource_type, "file");
			assert_eq!(resources, serde_json::json!([resource]));
		}
		other => panic!("decoded as {other:?}"),
	}

	let deleted_id = Uuid::new_v4();
	let deleted: native::Event = decode(&Event::ResourceDeleted {
		resource_type: "tag".to_string(),
		resource_id: deleted_id,
	});
	match deleted {
		native::Event::ResourceDeleted {
			resource_type,
			resource_id,
		} => {
			assert_eq!(resource_type, "tag");
			assert_eq!(resource_id, deleted_id);
		}
		other => panic!("decoded as {other:?}"),
	}

	let refresh: native::Event = decode(&Event::Refresh);
	assert!(
		matches!(refresh, native::Event::Refresh),
		"decoded as {refresh:?}"
	);
}

fn device() -> Device {
	let mut device = Device::new("Laptop".to_string());
	device.is_online = true;
	device.is_current = true;
	device.is_paired = true;
	device.is_connected = true;
	device
}

fn volume(name: &str) -> Volume {
	let mut volume = Volume::new(
		Uuid::new_v4(),
		VolumeFingerprint(format!("fingerprint-{name}")),
		name.to_string(),
		PathBuf::from(format!("/Volumes/{name}")),
	);
	volume.is_tracked = true;
	volume.volume_type = VolumeType::External;
	volume.mount_type = MountType::External;
	volume.disk_type = DiskType::SSD;
	volume.total_capacity = 1_000_000_000_000;
	volume.available_space = 250_000_000_000;
	volume
}

#[test]
fn device_lists_decode() {
	let input: ListLibraryDevicesInput = agree(&native::ListLibraryDevicesInput::sidebar());
	assert!(input.include_offline && input.show_paired && !input.include_details);

	// A list from before the ephemeral fields existed still decodes.
	let core = device();
	let mirrored: Vec<native::Device> = decode(&vec![core.clone()]);
	assert_eq!(mirrored[0].id, core.id);
	assert_eq!(mirrored[0].name, "Laptop");
	assert_eq!(mirrored[0].slug, core.slug);
	assert_eq!(mirrored[0].hardware_model, core.hardware_model);
	assert!(mirrored[0].is_online);
	assert!(mirrored[0].is_current && mirrored[0].is_paired && mirrored[0].is_connected);

	let mut legacy = serde_json::to_value(&core).unwrap();
	for field in ["is_current", "is_paired", "is_connected"] {
		legacy.as_object_mut().unwrap().remove(field);
	}
	let legacy: native::Device = serde_json::from_value(legacy).expect("decodes without flags");
	assert!(!legacy.is_current && !legacy.is_paired && !legacy.is_connected);

	assert_eq!(native::Device::RESOURCE_TYPE, Device::resource_type());

	for os in [
		OperatingSystem::MacOS,
		OperatingSystem::Windows,
		OperatingSystem::Linux,
		OperatingSystem::IOs,
		OperatingSystem::Android,
		OperatingSystem::Other,
	] {
		// A variant added to core stops this match compiling.
		match os {
			OperatingSystem::MacOS
			| OperatingSystem::Windows
			| OperatingSystem::Linux
			| OperatingSystem::IOs
			| OperatingSystem::Android
			| OperatingSystem::Other => {}
		}
		let _: native::OperatingSystem = same(&os);
	}
}

#[test]
fn volume_lists_decode() {
	for (native_filter, core_filter) in [
		(native::VolumeFilter::TrackedOnly, VolumeFilter::TrackedOnly),
		(
			native::VolumeFilter::UntrackedOnly,
			VolumeFilter::UntrackedOnly,
		),
		(native::VolumeFilter::All, VolumeFilter::All),
	] {
		match core_filter {
			VolumeFilter::TrackedOnly | VolumeFilter::UntrackedOnly | VolumeFilter::All => {}
		}
		let input: VolumeListQueryInput = agree(&native::VolumeListQueryInput {
			filter: native_filter,
		});
		assert_eq!(
			serde_json::to_value(input.filter).unwrap(),
			serde_json::to_value(core_filter).unwrap()
		);
	}

	let unknown = Volume::new(
		Uuid::new_v4(),
		VolumeFingerprint("fingerprint-unknown".to_string()),
		"Mystery".to_string(),
		PathBuf::from("/Volumes/Mystery"),
	);
	let tracked = volume("Photos");
	let output: native::VolumeListOutput = decode(&VolumeListOutput {
		volumes: vec![tracked.clone(), unknown.clone()],
	});
	assert_eq!(output.volumes.len(), 2);
	let photos = &output.volumes[0];
	assert_eq!(photos.id, tracked.id);
	assert_eq!(photos.device_id, tracked.device_id);
	assert_eq!(photos.name, "Photos");
	assert!(photos.is_tracked && photos.is_mounted && !photos.is_read_only && !photos.locked);
	assert_eq!(photos.mount_point, PathBuf::from("/Volumes/Photos"));
	assert_eq!(photos.volume_type, native::VolumeType::External);
	assert_eq!(photos.mount_type, native::MountType::External);
	assert_eq!(photos.disk_type, native::DiskType::SSD);
	assert_eq!(photos.total_capacity, 1_000_000_000_000);
	assert_eq!(photos.available_space, 250_000_000_000);

	// The daemon leaves an unknown type and disk out of the row.
	let json = serde_json::to_value(&unknown).unwrap();
	assert!(json.get("volume_type").is_none() && json.get("disk_type").is_none());
	let mystery = &output.volumes[1];
	assert_eq!(mystery.volume_type, native::VolumeType::Unknown);
	assert_eq!(mystery.disk_type, native::DiskType::Unknown);

	// An older daemon wrote `is_online` for `is_mounted`.
	let mut renamed = serde_json::to_value(&tracked).unwrap();
	let mounted = renamed
		.as_object_mut()
		.unwrap()
		.remove("is_mounted")
		.unwrap();
	renamed["is_online"] = mounted;
	let renamed: native::Volume = serde_json::from_value(renamed).expect("decodes is_online");
	assert!(renamed.is_mounted);

	assert_eq!(native::Volume::RESOURCE_TYPE, Volume::resource_type());

	for volume_type in [
		VolumeType::Primary,
		VolumeType::UserData,
		VolumeType::External,
		VolumeType::Secondary,
		VolumeType::System,
		VolumeType::Network,
		VolumeType::Cloud,
		VolumeType::Virtual,
		VolumeType::Unknown,
	] {
		match volume_type {
			VolumeType::Primary
			| VolumeType::UserData
			| VolumeType::External
			| VolumeType::Secondary
			| VolumeType::System
			| VolumeType::Network
			| VolumeType::Cloud
			| VolumeType::Virtual
			| VolumeType::Unknown => {}
		}
		let _: native::VolumeType = same(&volume_type);
	}
	for mount_type in [
		MountType::System,
		MountType::External,
		MountType::Network,
		MountType::User,
	] {
		match mount_type {
			MountType::System | MountType::External | MountType::Network | MountType::User => {}
		}
		let _: native::MountType = same(&mount_type);
	}
	for disk_type in [
		DiskType::SSD,
		DiskType::HDD,
		DiskType::Network,
		DiskType::Virtual,
		DiskType::Unknown,
	] {
		match disk_type {
			DiskType::SSD
			| DiskType::HDD
			| DiskType::Network
			| DiskType::Virtual
			| DiskType::Unknown => {}
		}
		let _: native::DiskType = same(&disk_type);
	}
}

#[test]
fn search_files_decode() {
	let core = FileSearchInput {
		scope: SearchScope::Path {
			path: physical("/photos"),
		},
		filters: filters(),
		mode: SearchMode::Full,
		sort: SortOptions {
			field: SortField::ModifiedAt,
			direction: SortDirection::Asc,
		},
		pagination: PaginationOptions {
			limit: 50,
			offset: 100,
		},
		..FileSearchInput::simple("beach".to_string())
	};
	// A search from the core decodes as the mirror and goes back unchanged.
	let mirrored: native::SearchFilesInput = same(&core);
	assert_eq!(mirrored.query, "beach");
	assert_eq!(mirrored.mode, native::SearchMode::Full);
	assert_eq!(mirrored.sort.field, native::SortField::ModifiedAt);
	assert_eq!(mirrored.sort.direction, native::SortDirection::Asc);
	assert_eq!(mirrored.pagination.limit, 50);
	assert_eq!(mirrored.pagination.offset, 100);

	// What the explorer sends, and every enum value the core can read.
	let sent = native::SearchFilesInput::new(
		"beach",
		native::SearchScope::Path {
			path: native_physical("/photos"),
		},
	);
	let input: FileSearchInput = agree(&sent);
	assert_eq!(input.query, "beach");
	assert_eq!(input.mode, SearchMode::Normal);
	assert_eq!(input.sort.field, SortField::Relevance);
	assert_eq!(input.sort.direction, SortDirection::Desc);
	assert_eq!(input.pagination.limit, 1000);
	assert_eq!(input.pagination.offset, 0);
	let library: FileSearchInput = agree(&native::SearchFilesInput::new(
		"beach",
		native::SearchScope::Library,
	));
	assert_eq!(library.scope, SearchScope::Library);

	for (native_mode, core_mode) in [
		(native::SearchMode::Fast, SearchMode::Fast),
		(native::SearchMode::Normal, SearchMode::Normal),
		(native::SearchMode::Full, SearchMode::Full),
	] {
		match core_mode {
			SearchMode::Fast | SearchMode::Normal | SearchMode::Full => {}
		}
		let back: SearchMode = decode(&native_mode);
		assert_eq!(back, core_mode);
	}
	for (native_field, core_field) in [
		(native::SortField::Relevance, SortField::Relevance),
		(native::SortField::Name, SortField::Name),
		(native::SortField::Size, SortField::Size),
		(native::SortField::ModifiedAt, SortField::ModifiedAt),
		(native::SortField::CreatedAt, SortField::CreatedAt),
		(native::SortField::IndexedAt, SortField::IndexedAt),
		(native::SortField::CapturedAt, SortField::CapturedAt),
	] {
		match core_field {
			SortField::Relevance
			| SortField::Name
			| SortField::Size
			| SortField::ModifiedAt
			| SortField::CreatedAt
			| SortField::IndexedAt
			| SortField::CapturedAt => {}
		}
		let back: SortField = decode(&native_field);
		assert_eq!(back, core_field);
	}
	for (native_direction, core_direction) in [
		(native::SortDirection::Asc, SortDirection::Asc),
		(native::SortDirection::Desc, SortDirection::Desc),
	] {
		match core_direction {
			SortDirection::Asc | SortDirection::Desc => {}
		}
		let back: SortDirection = decode(&native_direction);
		assert_eq!(back, core_direction);
	}

	let file = file(physical("/photos/a.jpg"), vec![tag("Beach")]);
	let search_id = Uuid::new_v4();
	let output = FileSearchOutput {
		files: vec![file.clone()],
		results: Vec::new(),
		total_found: 5_000,
		total_is_exact: false,
		search_id,
		facets: SearchFacets::default(),
		suggestions: Vec::new(),
		pagination: PaginationInfo {
			current_page: 2,
			total_pages: 5,
			has_next: true,
			has_previous: true,
			limit: 1000,
			offset: 1000,
		},
		execution_time_ms: 12,
		available_filters: Default::default(),
	};
	let mirrored: native::FileSearchOutput = decode(&output);
	assert_eq!(mirrored.files.len(), 1);
	assert_eq!(mirrored.files[0].id, file.id);
	assert_eq!(mirrored.total_found, 5_000);
	assert!(!mirrored.total_is_exact);
	assert_eq!(mirrored.search_id, search_id);
	let page = mirrored.pagination;
	assert_eq!((page.current_page, page.total_pages), (2, 5));
	assert!(page.has_next && page.has_previous);
	assert_eq!((page.limit, page.offset), (1000, 1000));
}

#[test]
fn file_details_decode() {
	let now = Utc::now();
	let content_id = Uuid::new_v4();
	let mut core = file(physical("/photos/a.jpg"), vec![tag("Beach")]);
	core.kind = EntryKind::Directory;
	core.thumbnail_path = Some(PathBuf::from("/cache/a.jpg"));
	core.duration_seconds = Some(12.5);
	core.accessed_at = Some(now);
	core.content_identity = Some(ContentIdentity {
		uuid: content_id,
		kind: ContentKind::Image,
		content_hash: "abc123".to_string(),
		integrity_hash: Some("def456".to_string()),
		mime_type_id: Some(3),
		text_content: None,
		total_size: 42,
		entry_count: 2,
		first_seen_at: now,
		last_verified_at: now,
	});
	core.image_media_data = Some(ImageMediaData {
		uuid: Uuid::new_v4(),
		width: Some(4000),
		height: Some(3000),
		blurhash: None,
		date_taken: Some(now),
		latitude: Some(48.85),
		longitude: Some(2.35),
		camera_make: Some("Fuji".to_string()),
		camera_model: Some("X-T5".to_string()),
		lens_model: Some("23mm".to_string()),
		focal_length: None,
		aperture: None,
		shutter_speed: None,
		iso: Some(200),
		orientation: Some(1),
		color_space: None,
		color_profile: None,
		bit_depth: None,
		artist: None,
		copyright: None,
		description: None,
	});
	core.video_media_data = Some(VideoMediaData {
		uuid: Uuid::new_v4(),
		width: Some(1920),
		height: Some(1080),
		blurhash: None,
		duration_seconds: Some(12.5),
		bit_rate: None,
		codec: Some("h264".to_string()),
		pixel_format: None,
		color_space: None,
		color_range: None,
		color_primaries: None,
		color_transfer: None,
		fps_num: None,
		fps_den: None,
		audio_codec: None,
		audio_channels: None,
		audio_sample_rate: None,
		audio_bit_rate: None,
		title: None,
		artist: None,
		album: None,
		creation_time: None,
		date_captured: None,
	});
	core.audio_media_data = Some(AudioMediaData {
		uuid: Uuid::new_v4(),
		duration_seconds: Some(180.0),
		bit_rate: None,
		sample_rate: None,
		channels: None,
		codec: None,
		title: Some("Song".to_string()),
		artist: Some("Band".to_string()),
		album: Some("Record".to_string()),
		album_artist: None,
		genre: None,
		year: None,
		track_number: None,
		disc_number: None,
		composer: None,
		publisher: None,
		copyright: None,
	});

	let mirrored: native::File = decode(&core);
	assert_eq!(mirrored.kind, native::EntryKind::Directory);
	assert!(mirrored.is_dir());
	assert_eq!(mirrored.name, core.name);
	assert_eq!(mirrored.extension, core.extension);
	assert_eq!(mirrored.size, 42);
	assert!(mirrored.is_local);
	assert_eq!(mirrored.duration_seconds, Some(12.5));
	assert_eq!(mirrored.thumbnail_path, Some(PathBuf::from("/cache/a.jpg")));
	assert_eq!(mirrored.content_kind, native::ContentKind::Image);
	for (mirror, core) in [
		(&mirrored.created_at, core.created_at),
		(&mirrored.modified_at, core.modified_at),
	] {
		assert_eq!(
			chrono::DateTime::parse_from_rfc3339(mirror).expect("RFC 3339"),
			core
		);
	}
	assert!(mirrored.accessed_at.is_some());
	let identity = mirrored.content_identity.expect("identity survives");
	assert_eq!(identity.uuid, content_id);
	assert_eq!(identity.kind, native::ContentKind::Image);
	assert_eq!(identity.content_hash, "abc123");
	let image = mirrored.image_media_data.expect("image data survives");
	assert_eq!((image.width, image.height), (Some(4000), Some(3000)));
	assert_eq!(image.latitude, Some(48.85));
	assert_eq!(image.camera_make.as_deref(), Some("Fuji"));
	assert_eq!(image.camera_model.as_deref(), Some("X-T5"));
	assert_eq!(image.lens_model.as_deref(), Some("23mm"));
	assert_eq!(image.orientation, Some(1));
	assert!(image.date_taken.is_some());
	let video = mirrored.video_media_data.expect("video data survives");
	assert_eq!((video.width, video.height), (Some(1920), Some(1080)));
	assert_eq!(video.duration_seconds, Some(12.5));
	assert_eq!(video.codec.as_deref(), Some("h264"));
	let audio = mirrored.audio_media_data.expect("audio data survives");
	assert_eq!(audio.duration_seconds, Some(180.0));
	assert_eq!(audio.title.as_deref(), Some("Song"));
	assert_eq!(audio.artist.as_deref(), Some("Band"));
	assert_eq!(audio.album.as_deref(), Some("Record"));

	// Both of the other entry kinds, and a file the daemon has no preview
	// path for.
	for kind in [EntryKind::File, EntryKind::Directory, EntryKind::Symlink] {
		match kind {
			EntryKind::File | EntryKind::Directory | EntryKind::Symlink => {}
		}
		let _: native::EntryKind = same(&kind);
	}
	let mut bare = file(physical("/photos/b.jpg"), Vec::new());
	bare.thumbnail_path = None;
	let bare: native::File = decode(&bare);
	assert_eq!(bare.thumbnail_path, None);
	assert!(!bare.is_dir());

	// Every kind of content the daemon names.
	let kinds: Vec<ContentKind> = (0..256)
		.filter_map(|id| ContentKind::try_from(id).ok())
		.collect();
	assert!(kinds.len() >= 27, "core lost a content kind");
	for kind in kinds {
		let _: native::ContentKind = same(&kind);
	}
}

#[test]
fn file_commands_decode() {
	let target = physical("/photos/a.jpg");
	let rename: FileRenameInput = agree(&native::FileRenameInput {
		target: native_physical("/photos/a.jpg"),
		new_name: "b.jpg".to_string(),
	});
	assert_eq!(rename, FileRenameInput::new(target.clone(), "b.jpg"));

	// Moving to the trash and deleting for good differ in `permanent` alone.
	let trash: FileDeleteInput = agree(&native::FileDeleteInput::trash(vec![native_physical(
		"/photos/a.jpg",
	)]));
	assert!(!trash.permanent && trash.recursive);
	assert!(matches!(&trash.targets, DeleteTargets::Paths { paths } if *paths == [target.clone()]));
	let permanent: FileDeleteInput = agree(&native::FileDeleteInput {
		targets: native::DeleteTargets::Paths {
			paths: vec![native_physical("/photos/a.jpg")],
		},
		permanent: true,
		recursive: false,
	});
	assert!(permanent.permanent && !permanent.recursive);

	for (native_method, core_method) in [
		(native::CopyMethod::Auto, CopyMethod::Auto),
		(native::CopyMethod::Atomic, CopyMethod::Atomic),
		(native::CopyMethod::Streaming, CopyMethod::Streaming),
	] {
		match core_method {
			CopyMethod::Auto | CopyMethod::Atomic | CopyMethod::Streaming => {}
		}
		let back: CopyMethod = decode(&native_method);
		assert_eq!(back, core_method);
	}
	for (native_resolution, core_resolution) in [
		(
			native::FileConflictResolution::Overwrite,
			FileConflictResolution::Overwrite,
		),
		(
			native::FileConflictResolution::AutoModifyName,
			FileConflictResolution::AutoModifyName,
		),
		(
			native::FileConflictResolution::Skip,
			FileConflictResolution::Skip,
		),
		(
			native::FileConflictResolution::Abort,
			FileConflictResolution::Abort,
		),
	] {
		match core_resolution {
			FileConflictResolution::Overwrite
			| FileConflictResolution::AutoModifyName
			| FileConflictResolution::Skip
			| FileConflictResolution::Abort => {}
		}
		let back: FileConflictResolution = decode(&native_resolution);
		assert_eq!(back, core_resolution);
	}

	for move_files in [false, true] {
		let copy: FileCopyInput = agree(&native::FileCopyInput::new(
			vec![native_physical("/photos/a.jpg")],
			native_physical("/backup"),
			move_files,
		));
		assert_eq!(
			copy.sources,
			SdPathBatch {
				paths: vec![target.clone()]
			}
		);
		assert_eq!(copy.destination, physical("/backup"));
		assert_eq!(copy.move_files, move_files);
		assert!(!copy.overwrite && !copy.verify_checksum && copy.preserve_timestamps);
		assert_eq!(copy.copy_method, CopyMethod::Auto);
		assert_eq!(copy.on_conflict, None);
	}
	let resolved: FileCopyInput = agree(&native::FileCopyInput {
		on_conflict: Some(native::FileConflictResolution::Skip),
		overwrite: true,
		..native::FileCopyInput::new(
			vec![native_physical("/photos/a.jpg")],
			native_physical("/backup"),
			false,
		)
	});
	assert_eq!(resolved.on_conflict, Some(FileConflictResolution::Skip));
	assert!(resolved.overwrite);

	let job = Uuid::new_v4();
	let receipt: native::JobReceipt = same(&JobReceipt {
		id: JobId(job),
		job_name: "file_copy".to_string(),
	});
	assert_eq!(receipt.id, job);
	assert_eq!(receipt.job_name, "file_copy");
}

#[test]
fn sidebar_layouts_decode() {
	let _: () = decode(&SystemFoldersInput);
	let _: () = decode(&native::SystemFoldersInput);
	let _: () = decode(&LayoutsListQueryInput);
	let _: () = decode(&native::LayoutsListQueryInput);

	let folders: native::SystemFoldersOutput = decode(&SystemFoldersOutput {
		folders: vec![SystemFolder {
			name: "Pictures".to_string(),
			path: PathBuf::from("/Users/me/Pictures"),
			sd_path: physical("/System/Volumes/Data/Users/me/Pictures"),
		}],
	});
	assert_eq!(folders.folders[0].name, "Pictures");
	assert_eq!(folders.folders[0].path, PathBuf::from("/Users/me/Pictures"));
	assert_eq!(
		folders.folders[0].sd_path,
		native_physical("/System/Volumes/Data/Users/me/Pictures")
	);

	let layout = Layout::new(
		"Default".to_string(),
		"Folder".to_string(),
		"#FF0000".to_string(),
	);
	let listing: native::LayoutsListOutput = decode(&LayoutsListOutput {
		layouts: vec![layout.clone()],
	});
	assert_eq!(listing.layouts[0].id, layout.id);
	assert_eq!(listing.layouts[0].name, "Default");
	assert_eq!(listing.layouts[0].icon, "Folder");
	assert_eq!(listing.layouts[0].color, "#FF0000");
	assert_eq!(listing.layouts[0].order, layout.order);

	let query: SidebarLayoutQueryInput = decode(&native::SidebarLayoutQueryInput {
		layout_id: layout.id,
	});
	assert_eq!(query.layout_id, layout.id);

	// A layout with a group of every type, and an item of every type.
	let device_id = Uuid::new_v4();
	let group_types = vec![
		GroupType::QuickAccess,
		GroupType::Device { device_id },
		GroupType::Devices,
		GroupType::Volumes,
		GroupType::Tags,
		GroupType::Sources,
		GroupType::Cloud,
		GroupType::Custom,
	];
	let item_types = vec![
		ItemType::Overview,
		ItemType::Recents,
		ItemType::Favorites,
		ItemType::FileKinds,
		ItemType::Volume {
			volume_id: Uuid::new_v4(),
		},
		ItemType::Tag {
			tag_id: Uuid::new_v4(),
		},
		ItemType::Path {
			sd_path: physical("/photos"),
		},
		ItemType::Sources,
		ItemType::Source {
			source_id: "mail".to_string(),
		},
		ItemType::Redundancy,
		ItemType::Collection {
			slug: "screenshots".to_string(),
		},
		ItemType::Analyzer,
	];
	for group_type in &group_types {
		match group_type {
			GroupType::QuickAccess
			| GroupType::Device { .. }
			| GroupType::Devices
			| GroupType::Volumes
			| GroupType::Tags
			| GroupType::Sources
			| GroupType::Cloud
			| GroupType::Custom => {}
		}
	}
	for item_type in &item_types {
		match item_type {
			ItemType::Overview
			| ItemType::Recents
			| ItemType::Favorites
			| ItemType::FileKinds
			| ItemType::Volume { .. }
			| ItemType::Tag { .. }
			| ItemType::Path { .. }
			| ItemType::Sources
			| ItemType::Source { .. }
			| ItemType::Redundancy
			| ItemType::Collection { .. }
			| ItemType::Analyzer => {}
		}
	}

	let mut groups = Vec::new();
	for (order, group_type) in group_types.into_iter().enumerate() {
		let mut group = LayoutGroup::new(layout.id, format!("Group {order}"), group_type);
		group.order = order as i32;
		group.is_collapsed = order % 2 == 0;
		groups.push(LayoutGroupWithItems {
			items: item_types
				.iter()
				.cloned()
				.map(|item_type| LayoutItem::new(layout.id, group.id, item_type))
				.collect(),
			group,
		});
	}
	let mut pinned = LayoutItem::new_layout_level(
		layout.id,
		ItemType::Path {
			sd_path: physical("/photos"),
		},
	);
	pinned.resolved_file = Some(Box::new(file(physical("/photos"), Vec::new())));
	let sidebar = SidebarLayout {
		id: layout.id,
		layout: layout.clone(),
		layout_items: vec![pinned],
		groups,
	};

	let mirrored: native::SidebarLayout = decode(&sidebar);
	assert_eq!(mirrored.id, layout.id);
	assert_eq!(mirrored.layout.id, layout.id);
	assert_eq!(mirrored.groups.len(), sidebar.groups.len());
	assert_eq!(mirrored.layout_items.len(), 1);
	let pinned = &mirrored.layout_items[0];
	assert_eq!(pinned.group_id, None);
	assert_eq!(
		pinned.item_type,
		native::ItemType::Path {
			sd_path: native_physical("/photos")
		}
	);
	assert!(pinned.resolved_file.is_some());
	for (native_group, core_group) in mirrored.groups.iter().zip(&sidebar.groups) {
		assert_eq!(native_group.group.id, core_group.group.id);
		assert_eq!(native_group.group.name, core_group.group.name);
		assert_eq!(
			native_group.group.is_collapsed,
			core_group.group.is_collapsed
		);
		assert_eq!(native_group.group.order, core_group.group.order);
		assert_eq!(
			serde_json::to_value(&native_group.group.group_type).unwrap(),
			serde_json::to_value(&core_group.group.group_type).unwrap()
		);
		assert_eq!(native_group.items.len(), core_group.items.len());
		for (native_item, core_item) in native_group.items.iter().zip(&core_group.items) {
			assert_eq!(native_item.id, core_item.id);
			assert_eq!(native_item.group_id, core_item.group_id);
			assert_eq!(native_item.order, core_item.order);
			assert_eq!(
				serde_json::to_value(&native_item.item_type).unwrap(),
				serde_json::to_value(&core_item.item_type).unwrap()
			);
			assert!(native_item.resolved_file.is_none());
		}
	}
	assert_eq!(
		mirrored.groups[1].group.group_type,
		native::GroupType::Device { device_id }
	);
}

#[test]
fn tag_commands_decode() {
	let input: CreateTagInput = agree(&native::CreateTagInput {
		path: "Work/Clients/Acme".to_string(),
		color: Some("#3b82f6".to_string()),
		icon: None,
	});
	assert_eq!(input.path, "Work/Clients/Acme");
	assert_eq!(input.color.as_deref(), Some("#3b82f6"));
	assert_eq!(input.icon, None);
	input.validate().expect("a valid tag");

	let created = tag("Acme");
	let output: native::CreateTagOutput = decode(&CreateTagOutput {
		tag: created.clone(),
		created: false,
	});
	assert_tag(&output.tag, &created);
	assert_eq!(output.tag.path, created.path);
	assert_eq!(output.tag.icon, created.icon);
	assert!(!output.created);

	let applied: native::ApplyTagsOutput = same(&ApplyTagsOutput {
		targets_tagged: 3,
		targets_pending: 1,
		warnings: vec!["one skipped".to_string()],
	});
	assert_eq!((applied.targets_tagged, applied.targets_pending), (3, 1));
	assert_eq!(applied.warnings, vec!["one skipped".to_string()]);
	let removed: native::UnapplyTagsOutput = same(&UnapplyTagsOutput {
		targets_untagged: 2,
		targets_pending: 0,
		warnings: Vec::new(),
	});
	assert_eq!((removed.targets_untagged, removed.targets_pending), (2, 0));

	// A tag from before paths existed still decodes.
	let mut legacy = serde_json::to_value(tag("Old")).unwrap();
	for field in ["path", "icon"] {
		legacy.as_object_mut().unwrap().remove(field);
	}
	let legacy: native::Tag = serde_json::from_value(legacy).expect("decodes without path");
	assert_eq!(legacy.name, "Old");
	assert_eq!(legacy.path, "");
	assert_eq!(legacy.icon, None);
}
