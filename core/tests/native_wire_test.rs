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

use sd_core::domain::addressing::SdPath;
use sd_core::domain::content_identity::ContentKind;
use sd_core::domain::file::{EntryKind, File};
use sd_core::domain::resource::Identifiable;
use sd_core::domain::sidecar::{SidecarFormat, SidecarKind, SidecarVariant};
use sd_core::domain::Tag;
use sd_core::infra::wire::Wire;
use sd_core::ops::core::status::output::{
	CoreStatus, DeviceInfo, ServiceState, ServiceStatus, SystemInfo,
};
use sd_core::ops::files::query::{
	DirectoryListingInput, DirectoryListingOutput, DirectorySortBy, FileByIdQuery, LocalPathInput,
	LocalPathOutput,
};
use sd_core::ops::libraries::list::query::ListLibrariesInput;
use sd_core::ops::libraries::list::LibraryInfo;
use sd_core::ops::navigation::get::{NavigationFocusInput, NavigationFocusOutput};
use sd_core::ops::navigation::set::SetNavigationFocusInput;
use sd_core::ops::navigation::NavigationFocus;
use sd_core::ops::network::status::output::NetworkStatus;
use sd_core::ops::search::media::{MediaCursor, MediaSearchInput, MediaSearchOutput};
use sd_core::ops::search::{FileSearchInput, SearchFilters, SearchScope, TagFilter};
use sd_core::ops::sources::list::{ListSourcesInput, SourceInfo};
use sd_core::ops::tags::{
	ApplyTagsInput, SearchTagsInput, SearchTagsOutput, TagTargets, UnapplyTagsInput,
};
use sd_core::ops::thumbs::request::{ThumbRequestInput, ThumbRequestOutput, ThumbSource};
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
}
