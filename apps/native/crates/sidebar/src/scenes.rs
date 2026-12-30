//! The sidebar's preview scenes. `sidebar-library` pins a library in memory,
//! so it renders the same on every machine; `sidebar-live` follows the
//! harness's real daemon on the demo library.

use std::sync::Arc;

use gpui::{
	div, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
	Styled as _, Window,
};
use tokio::sync::broadcast;
use uuid::Uuid;

use sd_native_model::{ExplorerMode, ExplorerSession, WindowCx};
use sd_native_services::memory::MemoryClient;
use sd_native_services::wire::{
	Device, DiskType, LibraryInfo, MountType, OperatingSystem, SdPath, SourceInfo, SystemFolder,
	Tag, Volume, VolumeType,
};
use sd_native_services::{Client as _, Clients, LiveClient};
use sd_native_theme::ActiveTheme as _;
use sd_native_ui::scene::{Built, Progress, Scene, SceneEnv};

use crate::view::runtime;
use crate::Sidebar;

pub fn scenes() -> Vec<Scene> {
	vec![
		Scene {
			name: "sidebar-library",
			description: "The sidebar on a pinned library, open on Documents",
			needs_daemon: false,
			build: |_, window, cx| library(window, cx),
		},
		Scene {
			name: "sidebar-live",
			description: "The sidebar on the harness's demo library",
			needs_daemon: true,
			build: |env, window, cx| live(env, window, cx),
		},
	]
}

/// The sidebar in a column, as the shell draws it.
struct Frame {
	sidebar: Entity<Sidebar>,
}

impl Render for Frame {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.size_full()
			.flex()
			.bg(theme.sidebar)
			.text_color(theme.sidebar_ink)
			.text_size(theme.text_sm)
			.child(self.sidebar.clone())
	}
}

fn id(n: u128) -> Uuid {
	Uuid::from_u128(n)
}

fn physical(path: &str) -> SdPath {
	SdPath::Physical {
		device_slug: "studio".into(),
		path: path.into(),
	}
}

fn folder(name: &str, path: &str) -> SystemFolder {
	SystemFolder {
		name: name.into(),
		path: path.into(),
		sd_path: physical(path),
	}
}

fn device(n: u128, name: &str, slug: &str, os: OperatingSystem, current: bool) -> Device {
	Device {
		id: id(n),
		name: name.into(),
		slug: slug.into(),
		os,
		hardware_model: None,
		is_online: current,
		is_current: current,
		is_paired: !current,
		is_connected: current,
	}
}

fn source(n: u128, name: &str, root: Option<&str>, attached: bool) -> SourceInfo {
	SourceInfo {
		id: id(n),
		name: name.into(),
		data_type: "file".into(),
		adapter_id: None,
		item_count: 0,
		status: "idle".into(),
		root: root.map(str::to_owned),
		volume_uuid: None,
		attached,
		device_id: None,
	}
}

fn volume(n: u128, name: &str, mount: &str, mounted: bool, disk: DiskType) -> Volume {
	Volume {
		id: id(n),
		device_id: id(1),
		name: name.into(),
		is_tracked: true,
		mount_point: mount.into(),
		volume_type: VolumeType::External,
		mount_type: MountType::External,
		disk_type: disk,
		total_capacity: 0,
		available_space: 0,
		is_read_only: false,
		is_mounted: mounted,
		locked: false,
	}
}

fn tag(n: u128, name: &str, color: Option<&str>) -> Tag {
	Tag {
		id: id(n),
		path: name.to_lowercase(),
		name: name.into(),
		color: color.map(str::to_owned),
		icon: None,
	}
}

/// A library with everything the sidebar lists, including an unplugged
/// source, an offline device and an unmounted volume.
fn demo_client() -> (Arc<MemoryClient>, Uuid) {
	let library = id(100);
	let client = MemoryClient::online(vec![LibraryInfo {
		id: library,
		name: "Demo".into(),
	}]);
	client.set_system_folders(vec![
		folder("Home", "/Users/jamie"),
		folder("Desktop", "/Users/jamie/Desktop"),
		folder("Documents", "/Users/jamie/Documents"),
		folder("Downloads", "/Users/jamie/Downloads"),
		folder("Pictures", "/Users/jamie/Pictures"),
	]);
	client.set_sources(vec![
		source(10, "Photos", Some("/Users/jamie/Pictures"), true),
		source(11, "Projects", Some("/Users/jamie/Projects"), true),
		source(12, "Backup Drive", Some("/Volumes/Backup"), false),
	]);
	client.set_devices(vec![
		device(1, "Mac Studio", "studio", OperatingSystem::MacOS, true),
		device(2, "iPhone", "iphone", OperatingSystem::IOs, false),
	]);
	client.set_volumes(vec![
		volume(20, "Macintosh HD", "/", true, DiskType::SSD),
		volume(21, "Backup", "/Volumes/Backup", false, DiskType::HDD),
	]);
	client.set_tags(vec![
		tag(30, "Important", Some("#EF4444")),
		tag(31, "Work", Some("#3B82F6")),
		tag(32, "Travel", Some("#10B981")),
		tag(33, "Unsorted", None),
	]);
	(Arc::new(client), library)
}

fn library(window: &mut Window, cx: &mut App) -> Built {
	let (client, library) = demo_client();
	mount(
		Clients::from_one(client),
		library,
		Some(physical("/Users/jamie/Documents")),
		window,
		cx,
	)
}

fn live(env: &SceneEnv, window: &mut Window, cx: &mut App) -> Built {
	let Some(daemon) = env.daemon.clone() else {
		return failed("the harness gave no daemon", cx);
	};
	let client = Arc::new(LiveClient::new(daemon.socket_addr, daemon.data_dir));
	let libraries = runtime().block_on(client.libraries());
	let Some(library) = libraries
		.ok()
		.and_then(|libraries| libraries.into_iter().next())
	else {
		return failed("the daemon has no library open", cx);
	};
	mount(Clients::from_one(client), library.id, None, window, cx)
}

/// A scene that cannot show what it is named for.
fn failed(reason: &str, cx: &mut App) -> Built {
	let sidebar = Sidebar::build(cx);
	let reason = reason.to_owned();
	Built {
		view: cx.new(|_| Frame { sidebar }).into(),
		focus: None,
		progress: Box::new(move |_| Progress::Failed(reason.clone())),
	}
}

/// A sidebar over `clients` on `library`, with a session open at `at`.
fn mount(
	clients: Clients,
	library: Uuid,
	at: Option<SdPath>,
	window: &mut Window,
	cx: &mut App,
) -> Built {
	WindowCx {
		clients,
		library_id: Some(library),
		events: broadcast::channel(16).0,
	}
	.install(window, cx);
	let mode = at.map_or_else(
		|| ExplorerMode::Search {
			query: "".into(),
			scope: None,
		},
		ExplorerMode::Browse,
	);
	let session = cx.new(|_| ExplorerSession::new(mode));
	let sidebar = Sidebar::build(cx);
	sidebar.update(cx, |sidebar, cx| sidebar.set_session(session, cx));
	let watched = sidebar.clone();
	Built {
		view: cx.new(|_| Frame { sidebar }).into(),
		focus: None,
		progress: Box::new(move |cx| {
			// The place lists settle together with the devices.
			if watched.read(cx).data().devices.is_empty() {
				Progress::Waiting("the sidebar's queries".into())
			} else {
				Progress::Settled
			}
		}),
	}
}
