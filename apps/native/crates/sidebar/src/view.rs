//! The sidebar view: React's `components/Sidebar/{index,SidebarItem,
//! SidebarSection}.tsx` (`packages/interface/src/`), fed by the window's
//! clients and following the pane's `ExplorerSession`.
//!
//! The view reads its window's [`WindowCx`] on first render and loads the
//! library's places, sources, devices, volumes and tags. It reloads when a
//! resource of one of those kinds changes, or the window is told to refetch.
//! Rows navigate the bound session.
//! There is no library switcher: each window is bound to one library, and the
//! libraries are listed in the macOS menu bar (owner decision, 2026-12-22).

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use gpui::{
	div, img, px, svg, AnyElement, AnyView, App, AppContext as _, AsyncApp, Context, Entity,
	FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
	SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity,
	Window,
};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use uuid::Uuid;

use sd_native_model::adapters::dir::{on_daemon, DaemonRuntime};
use sd_native_model::{ExplorerMode, ExplorerSession, WindowCx};
use sd_native_services::wire::{Event, SdPath};
use sd_native_services::Clients;
use sd_native_theme::{ActiveTheme as _, Assets};

use crate::data::{Mark, Row, Section, SidebarData, Target, Tone, NOT_YET};
use crate::layout::*;

/// How long events must stop before the sidebar refetches, so a burst costs
/// one reload.
const REFETCH_AFTER: Duration = Duration::from_millis(100);

/// The resource types whose changes the sidebar redraws for.
const WATCHED: [&str; 5] = ["device", "volume", "tag", "source", "location"];

pub struct Sidebar {
	session: Option<Entity<ExplorerSession>>,
	data: SidebarData,
	/// Section ids the user collapsed. Local to the window; persisting it
	/// through `layouts.update_group` is wave 2.
	collapsed: HashSet<&'static str>,
	/// The nav's top padding: it clears the system's window buttons when the
	/// app draws under them.
	top_inset: Pixels,
	/// The library the running load and event tasks serve.
	serving: Option<Uuid>,
	tasks: Vec<Task<()>>,
	_session_subscription: Option<Subscription>,
}

impl Sidebar {
	pub fn build(cx: &mut App) -> Entity<Sidebar> {
		cx.new(|_| Sidebar::new())
	}

	fn new() -> Sidebar {
		Sidebar {
			session: None,
			data: SidebarData::default(),
			collapsed: HashSet::new(),
			top_inset: NAV_PADDING,
			serving: None,
			tasks: Vec::new(),
			_session_subscription: None,
		}
	}

	/// Follow `session` for the active row, and navigate it on a click.
	pub fn set_session(&mut self, session: Entity<ExplorerSession>, cx: &mut Context<Self>) {
		self._session_subscription = Some(cx.observe(&session, |_, _, cx| cx.notify()));
		self.session = Some(session);
		cx.notify();
	}

	/// The nav's top padding, `pt-[43px]` where the app draws under the
	/// title bar (`components/Sidebar/index.tsx:371`).
	pub fn set_top_inset(&mut self, inset: Pixels, cx: &mut Context<Self>) {
		self.top_inset = inset;
		cx.notify();
	}

	/// The daemon's answers as last loaded.
	pub fn data(&self) -> &SidebarData {
		&self.data
	}

	/// Start loading for the window's library, once per library.
	fn ensure_serving(&mut self, window: &Window, cx: &mut Context<Self>) {
		let Some(wcx) = WindowCx::get(window, cx).cloned() else {
			return;
		};
		let Some(library) = wcx.library_id else {
			// The window left its library: stop reading it.
			if self.serving.take().is_some() {
				self.tasks.clear();
				self.data = SidebarData::default();
			}
			return;
		};
		if self.serving == Some(library) {
			return;
		}
		self.serving = Some(library);
		// Replacing the tasks drops, and so cancels, the old library's.
		let clients = wcx.clients.clone();
		let mut events = wcx.subscribe();
		let load = cx.spawn({
			let clients = clients.clone();
			async move |this, cx| {
				reload(&this, cx, clients, library).await;
			}
		});
		let watch = cx.spawn(async move |this, cx| loop {
			let changed = match events.recv().await {
				Ok(event) => watched(&event),
				// Missed events: anything may have changed.
				Err(RecvError::Lagged(_)) => true,
				Err(RecvError::Closed) => break,
			};
			if !changed {
				continue;
			}
			// Let a burst finish, then reload once.
			loop {
				cx.background_executor().timer(REFETCH_AFTER).await;
				let mut more = false;
				loop {
					match events.try_recv() {
						Ok(event) => more |= watched(&event),
						Err(TryRecvError::Lagged(_)) => more = true,
						Err(TryRecvError::Empty | TryRecvError::Closed) => break,
					}
				}
				if !more {
					break;
				}
			}
			if !reload(&this, cx, clients.clone(), library).await {
				break;
			}
		});
		self.tasks = vec![load, watch];
	}

	fn open(&mut self, target: SdPath, cx: &mut Context<Self>) {
		if let Some(session) = &self.session {
			session.update(cx, |session, cx| {
				session.navigate(ExplorerMode::Browse(target), cx)
			});
		}
	}

	fn toggle(&mut self, section: &'static str, cx: &mut Context<Self>) {
		if !self.collapsed.remove(section) {
			self.collapsed.insert(section);
		}
		cx.notify();
	}
}

/// Fetch every query and hand the result to the view. False once the view is
/// gone.
async fn reload(
	this: &WeakEntity<Sidebar>,
	cx: &mut AsyncApp,
	clients: Clients,
	library: Uuid,
) -> bool {
	// Live clients need a tokio reactor; gpui's executor has none.
	let runtime = cx.update(|cx| cx.try_global::<DaemonRuntime>().cloned());
	let Some(data) = on_daemon(runtime, fetch(clients, library)).await else {
		return true;
	};
	this.update(cx, |this, cx| {
		// A reload that lost the race against a library change is stale.
		if this.serving == Some(library) && this.data != data {
			this.data = data;
			cx.notify();
		}
	})
	.is_ok()
}

/// The five sidebar queries. One that fails leaves its list empty and is
/// logged, so the rest still show.
pub async fn fetch(clients: Clients, library: Uuid) -> SidebarData {
	let (system_folders, sources, devices, volumes, tags) = tokio::join!(
		clients.sidebar.system_folders(library),
		clients.sidebar.sources(library),
		clients.sidebar.devices(library),
		clients.sidebar.volumes(library),
		clients.tags.search(library, String::new()),
	);
	SidebarData {
		system_folders: kept("paths.system_folders", system_folders),
		sources: kept("sources.list", sources),
		devices: kept("devices.list", devices),
		volumes: kept("volumes.list", volumes),
		tags: kept("tags.search", tags),
	}
}

fn kept<T, E: std::fmt::Display>(op: &str, result: Result<Vec<T>, E>) -> Vec<T> {
	result.unwrap_or_else(|error| {
		tracing::warn!(%error, op, "the sidebar could not load a list");
		Vec::new()
	})
}

/// Whether an event is about something the sidebar lists.
fn watched(event: &Event) -> bool {
	match event {
		Event::ResourceChanged { resource_type, .. }
		| Event::ResourceChangedBatch { resource_type, .. }
		| Event::ResourceDeleted { resource_type, .. } => WATCHED.contains(&resource_type.as_str()),
		// Everything may have changed.
		Event::Refresh => true,
	}
}

/// Run `future` on the runtime live clients need: gpui's executor has no
/// tokio reactor. W1-1 (SD-111) replaces this with the process-wide daemon
/// handle's runtime.
pub fn spawn_on_runtime<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
	F: std::future::Future + Send + 'static,
	F::Output: Send + 'static,
{
	runtime().spawn(future)
}

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
	static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
	RUNTIME.get_or_init(|| {
		tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.thread_name("sd-native-sidebar")
			.enable_all()
			.build()
			.expect("the sidebar's runtime starts")
	})
}

impl Render for Sidebar {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		self.ensure_serving(window, cx);
		let current = self
			.session
			.as_ref()
			.and_then(|session| session.read(cx).path().cloned());
		let sections = self.data.sections();
		let list = div()
			.id("sidebar-sections")
			.min_h_0()
			.flex_1()
			.flex()
			.flex_col()
			.gap(SECTIONS_GAP)
			.overflow_y_scroll()
			.pb(SECTIONS_PADDING_BOTTOM)
			.children(
				sections
					.iter()
					.map(|section| self.section(section, current.as_ref(), cx)),
			);
		let theme = cx.theme();
		// `flex h-full flex-col p-2`, `width: SHELL_SIDEBAR_WIDTH` (`index.tsx:351-352`).
		div()
			.flex_none()
			.w(SIDEBAR_WIDTH)
			.h_full()
			.flex()
			.flex_col()
			.p(SIDEBAR_PADDING)
			.child(
				// `flex h-full flex-col overflow-hidden bg-sidebar` (`index.tsx:356-358`).
				div()
					.h_full()
					.flex()
					.flex_col()
					.overflow_hidden()
					.bg(theme.sidebar)
					.child(
						// `relative flex h-full flex-col p-2.5 pb-2` (`index.tsx:370`).
						div()
							.relative()
							.h_full()
							.flex()
							.flex_col()
							.px(NAV_PADDING)
							.pt(self.top_inset)
							.pb(NAV_PADDING_BOTTOM)
							.child(list)
							.child(footer(cx)),
					),
			)
	}
}

impl Sidebar {
	/// `SidebarSection` (`components/Sidebar/SidebarSection.tsx:24-53`).
	fn section(
		&self,
		section: &Section,
		current: Option<&SdPath>,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		let collapsed = self.collapsed.contains(section.id);
		let heading = section
			.title
			.map(|title| self.heading(section.id, title, collapsed, cx));
		let rows = (!collapsed).then(|| {
			div()
				.flex()
				.flex_col()
				.gap(ROW_GAP)
				.children(section.rows.iter().map(|row| {
					let active = row.is_active(current);
					self.row(row, active, cx)
				}))
		});
		// `space-y-1`.
		div()
			.flex()
			.flex_col()
			.gap(SECTION_GAP)
			.children(heading)
			.children(rows)
	}

	/// The heading, a button that folds its section.
	fn heading(
		&self,
		id: &'static str,
		title: &'static str,
		collapsed: bool,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		let theme = cx.theme();
		let (faint, dull) = (theme.sidebar_ink_faint, theme.sidebar_ink_dull);
		// `flex h-6 items-center gap-1 px-1`, then `text-sidebar-ink-faint
		// flex min-w-0 flex-1 items-center gap-1.5 rounded px-1 text-[11px]
		// font-semibold uppercase tracking-wide`.
		div()
			.id(SharedString::from(format!("sidebar-heading-{id}")))
			.h(HEADING_HEIGHT)
			.px(HEADING_PADDING_X)
			.flex()
			.items_center()
			.gap(HEADING_GAP)
			.cursor_pointer()
			.text_size(HEADING_TEXT)
			.font_weight(FontWeight::SEMIBOLD)
			.text_color(faint)
			.hover(move |style| style.text_color(dull))
			.on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx)))
			.child(glyph(
				if collapsed {
					"caret-right"
				} else {
					"caret-down"
				},
				HEADING_CARET,
				faint,
			))
			.child(
				div()
					.flex_1()
					.min_w_0()
					.px(HEADING_PADDING_X)
					.truncate()
					.child(SharedString::from(title.to_uppercase())),
			)
	}

	/// `SidebarItem` (`components/Sidebar/SidebarItem.tsx:84-107`).
	fn row(&self, row: &Row, active: bool, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let (bg, ink) = match (active, row.tone) {
			(true, _) => (theme.sidebar_selected, theme.sidebar_ink),
			(false, Tone::Default) => (gpui::transparent_black(), theme.sidebar_ink_dull),
			(false, Tone::Muted) => (gpui::transparent_black(), theme.sidebar_ink_faint),
		};
		let mark: AnyElement = match &row.mark {
			Mark::Glyph(name) => glyph(name, ITEM_ICON, ink).into_any_element(),
			Mark::Art(name) => img(SharedString::from(Assets::kind(name)))
				.size(ITEM_ART)
				.flex_none()
				.into_any_element(),
			Mark::Dot(color) => div()
				.size(TAG_DOT)
				.rounded_full()
				.bg(Hsla::from(gpui::rgb(*color)))
				.into_any_element(),
		};
		// `flex size-4 shrink-0 items-center justify-center`, `opacity-70` idle.
		let slot = div()
			.flex_none()
			.size(ITEM_ICON)
			.flex()
			.items_center()
			.justify_center()
			.when_idle(!active)
			.child(mark);
		let status = row.status.map(|status| {
			div()
				.id(SharedString::from(format!("{}-status", row.id)))
				.flex_none()
				.size(ITEM_ICON)
				.flex()
				.items_center()
				.justify_center()
				.child(glyph(status.glyph, STATUS_GLYPH, theme.sidebar_ink_faint))
				.tooltip(tooltip(status.tooltip))
		});
		let hover_bg = theme.sidebar_box;
		let hover_ink = theme.sidebar_ink;
		// `flex h-8 w-full min-w-0 items-center gap-2 rounded-lg px-2 text-sm font-medium`.
		let item = div()
			.id(SharedString::from(row.id.clone()))
			.h(ITEM_HEIGHT)
			.w_full()
			.min_w_0()
			.px(ITEM_PADDING_X)
			.flex()
			.items_center()
			.gap(ITEM_GAP)
			.rounded(theme.radius_lg)
			.bg(bg)
			.text_size(theme.text_sm)
			.font_weight(FontWeight::MEDIUM)
			.text_color(ink)
			.child(slot)
			// `min-w-0 flex-1 truncate`.
			.child(div().min_w_0().flex_1().truncate().child(row.label.clone()))
			.children(status);
		match &row.target {
			Target::Browse(target) => {
				let target = target.clone();
				item.cursor_pointer()
					.when_inactive(!active, move |style| {
						style.bg(hover_bg).text_color(hover_ink)
					})
					.on_click(cx.listener(move |this, _, _, cx| this.open(target.clone(), cx)))
					.into_any_element()
			}
			// `opacity-40 cursor-not-allowed`.
			Target::Disabled(reason) => item
				.opacity(ITEM_DISABLED_OPACITY)
				.cursor_not_allowed()
				.tooltip(tooltip(reason))
				.into_any_element(),
		}
	}
}

/// The footer: Activity and Settings, `flex shrink-0 items-center
/// justify-between pt-2` (`index.tsx:623`). Neither has a route in the native
/// client yet, so both are disabled with a tooltip.
fn footer(cx: &App) -> impl IntoElement {
	div()
		.flex_none()
		.pt(FOOTER_PADDING_TOP)
		.flex()
		.items_center()
		.justify_between()
		.child(circle_button("sidebar-activity", "list-bullets", cx))
		.child(circle_button("sidebar-settings", "gear-six", cx))
}

/// `CircleButton size="lg"`, default variant: `flex items-center
/// justify-center border border-app-line/50 rounded-full h-9 w-9
/// bg-app-overlay/80 text-sidebar-ink-dull` (`@spacedrive/primitives` 0.2.3).
fn circle_button(id: &'static str, name: &'static str, cx: &App) -> impl IntoElement {
	let theme = cx.theme();
	div()
		.id(id)
		.size(CIRCLE_BUTTON)
		.flex()
		.items_center()
		.justify_center()
		.rounded_full()
		.border_1()
		.border_color(theme.app_line.opacity(0.5))
		.bg(theme.app_overlay.opacity(0.8))
		.opacity(ITEM_DISABLED_OPACITY)
		.cursor_not_allowed()
		.tooltip(tooltip(NOT_YET))
		.child(glyph(name, CIRCLE_BUTTON_ICON, theme.sidebar_ink_dull))
}

/// A bold Phosphor glyph. The theme crate's `Icon` list carries the regular
/// weight only, so the sidebar names the bold files directly.
fn glyph(name: &str, size: Pixels, color: Hsla) -> impl IntoElement {
	svg()
		.path(SharedString::from(Assets::phosphor("bold", name)))
		.flex_none()
		.size(size)
		.text_color(color)
}

/// The text a tooltip shows.
struct Tip(SharedString);

impl Render for Tip {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		div()
			.px(px(8.0))
			.py(px(4.0))
			.rounded(theme.radius_md)
			.border_1()
			.border_color(theme.app_line)
			.bg(theme.app_overlay)
			.text_size(theme.text_xs)
			.text_color(theme.ink)
			.child(self.0.clone())
	}
}

fn tooltip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
	move |_, cx| cx.new(|_| Tip(text.into())).into()
}

trait Idle: gpui::Styled + Sized {
	/// An idle row's icon, `opacity-70`.
	fn when_idle(self, idle: bool) -> Self {
		if idle {
			self.opacity(ITEM_ICON_IDLE_OPACITY)
		} else {
			self
		}
	}
}

impl<T: gpui::Styled> Idle for T {}

trait WhenInactive: gpui::StatefulInteractiveElement + Sized {
	/// Hover style for an inactive row (`hover:bg-sidebar-box hover:text-sidebar-ink`).
	fn when_inactive(
		self,
		inactive: bool,
		style: impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement + 'static,
	) -> Self {
		if inactive {
			self.hover(style)
		} else {
			self
		}
	}
}

impl<T: gpui::StatefulInteractiveElement> WhenInactive for T {}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use sd_native_services::memory::MemoryClient;
	use sd_native_services::wire::{
		Device, DiskType, MountType, OperatingSystem, Tag, Volume, VolumeType,
	};

	use super::*;

	#[tokio::test]
	async fn fetch_reads_every_list_and_survives_an_empty_library() {
		let client = Arc::new(MemoryClient::online(Vec::new()));
		let library = Uuid::from_u128(1);
		assert_eq!(
			fetch(Clients::from_one(client.clone()), library).await,
			SidebarData::default()
		);

		let tag = Tag {
			id: Uuid::from_u128(2),
			path: "red".into(),
			name: "Red".into(),
			color: Some("#EF4444".into()),
			icon: None,
		};
		client.set_tags(vec![tag.clone()]);
		let data = fetch(Clients::from_one(client), library).await;
		assert_eq!(data.tags, [tag]);
	}

	/// Answer the sidebar's loads on the test executor, so
	/// `run_until_parked` waits for them.
	fn install_test_runtime(cx: &mut gpui::TestAppContext) {
		cx.update(|cx| {
			let executor = cx.background_executor().clone();
			cx.set_global(DaemonRuntime(Arc::new(move |call| {
				executor.spawn(call).detach()
			})));
		});
	}

	/// Let a burst of events end, and the reload after it finish.
	fn settle(cx: &mut gpui::VisualTestContext) {
		cx.run_until_parked();
		cx.executor().advance_clock(REFETCH_AFTER * 2);
		cx.run_until_parked();
	}

	fn tag(id: u128, name: &str) -> Tag {
		Tag {
			id: Uuid::from_u128(id),
			path: name.to_lowercase(),
			name: name.into(),
			color: None,
			icon: None,
		}
	}

	/// A sidebar in a window whose context carries `events`, loaded once.
	fn mounted(
		client: &Arc<MemoryClient>,
		events: &tokio::sync::broadcast::Sender<Event>,
		cx: &mut gpui::TestAppContext,
	) -> (Entity<Sidebar>, gpui::VisualTestContext) {
		install_test_runtime(cx);
		cx.update(sd_native_theme::Theme::init);
		let (clients, events) = (Clients::from_one(client.clone()), events.clone());
		let (sidebar, cx) = cx.add_window_view(move |window, cx| {
			WindowCx {
				clients,
				library_id: Some(Uuid::from_u128(1)),
				events,
			}
			.install(window, cx);
			Sidebar::new()
		});
		let mut cx = cx.clone();
		cx.update(|window, cx| {
			sidebar.update(cx, |sidebar, cx| sidebar.ensure_serving(window, cx))
		});
		(sidebar, cx)
	}

	#[gpui::test]
	fn a_resource_change_or_a_resync_reloads_the_sidebar(cx: &mut gpui::TestAppContext) {
		let client = Arc::new(MemoryClient::online(Vec::new()));
		client.set_tags(vec![tag(1, "Red")]);
		let (events, _keep) = tokio::sync::broadcast::channel(16);
		let (sidebar, mut cx) = mounted(&client, &events, cx);
		settle(&mut cx);
		assert_eq!(sidebar.read_with(&cx, |s, _| s.data.tags.len()), 1);

		// A tag change on the bus reloads the tags.
		client.set_tags(vec![tag(1, "Red"), tag(2, "Blue")]);
		events
			.send(Event::ResourceChanged {
				resource_type: "tag".into(),
				resource: Default::default(),
				metadata: None,
			})
			.unwrap();
		settle(&mut cx);
		assert_eq!(sidebar.read_with(&cx, |s, _| s.data.tags.len()), 2);

		// A change to something the sidebar does not list does not.
		client.set_tags(vec![tag(3, "Green")]);
		events
			.send(Event::ResourceChanged {
				resource_type: "file".into(),
				resource: Default::default(),
				metadata: None,
			})
			.unwrap();
		settle(&mut cx);
		assert_eq!(sidebar.read_with(&cx, |s, _| s.data.tags.len()), 2);

		// A resync, which the window sends as `Refresh`, reloads everything.
		events.send(Event::Refresh).unwrap();
		settle(&mut cx);
		assert_eq!(
			sidebar.read_with(&cx, |s, _| s.data.tags.clone()),
			[tag(3, "Green")]
		);
	}

	#[gpui::test]
	fn a_window_without_a_library_stops_serving(cx: &mut gpui::TestAppContext) {
		let client = Arc::new(MemoryClient::online(Vec::new()));
		client.set_tags(vec![tag(1, "Red")]);
		let (events, _keep) = tokio::sync::broadcast::channel(16);
		let (sidebar, mut cx) = mounted(&client, &events, cx);
		settle(&mut cx);
		assert_eq!(sidebar.read_with(&cx, |s, _| s.data.tags.len()), 1);

		cx.update(|window, cx| {
			let mut window_cx = WindowCx::get(window, cx).cloned().unwrap();
			window_cx.library_id = None;
			window_cx.install(window, cx);
			sidebar.update(cx, |sidebar, cx| sidebar.ensure_serving(window, cx));
		});
		assert_eq!(sidebar.read_with(&cx, |s, _| s.serving), None);
		assert_eq!(
			sidebar.read_with(&cx, |s, _| s.data.clone()),
			SidebarData::default()
		);
	}

	/// Volumes that load before their device. The reload is the one a device
	/// event sets off (`only_the_sidebar_resources_trigger_a_reload`).
	#[gpui::test]
	async fn a_volume_becomes_browsable_once_its_device_loads(cx: &mut gpui::TestAppContext) {
		install_test_runtime(cx);
		let library = Uuid::from_u128(1);
		let device = |n: u128, slug: &str| Device {
			id: Uuid::from_u128(n),
			name: slug.into(),
			slug: slug.into(),
			os: OperatingSystem::MacOS,
			hardware_model: None,
			is_online: true,
			is_current: n == 1,
			is_paired: n != 1,
			is_connected: n != 1,
		};
		let client = Arc::new(MemoryClient::online(Vec::new()));
		client.set_devices(vec![device(1, "mac")]);
		client.set_volumes(vec![Volume {
			id: Uuid::from_u128(20),
			device_id: Uuid::from_u128(2),
			name: "Backup".into(),
			is_tracked: true,
			mount_point: "/Volumes/Backup".into(),
			volume_type: VolumeType::External,
			mount_type: MountType::External,
			disk_type: DiskType::SSD,
			total_capacity: 0,
			available_space: 0,
			is_read_only: false,
			is_mounted: true,
			locked: false,
		}]);
		let sidebar = cx.new(|_| {
			let mut sidebar = Sidebar::new();
			sidebar.serving = Some(library);
			sidebar
		});
		let this = sidebar.downgrade();
		let clients = Clients::from_one(client.clone());
		let target = |cx: &gpui::TestAppContext| {
			sidebar.read_with(cx, |sidebar, _| {
				let sections = sidebar.data.sections();
				let volumes = sections.iter().find(|section| section.id == "volumes");
				volumes.expect("volumes").rows[0].target.clone()
			})
		};

		assert!(reload(&this, &mut cx.to_async(), clients.clone(), library).await);
		assert_eq!(target(cx), Target::Disabled(crate::data::UNKNOWN_DEVICE));

		client.set_devices(vec![device(1, "mac"), device(2, "laptop")]);
		assert!(reload(&this, &mut cx.to_async(), clients, library).await);
		assert_eq!(
			target(cx),
			Target::Browse(SdPath::Physical {
				device_slug: "laptop".into(),
				path: "/Volumes/Backup".into()
			})
		);
	}

	#[test]
	fn only_the_sidebar_resources_trigger_a_reload() {
		let event = |resource_type: &str| Event::ResourceChanged {
			resource_type: resource_type.into(),
			resource: Default::default(),
			metadata: None,
		};
		assert!(watched(&event("tag")));
		assert!(watched(&event("volume")));
		assert!(watched(&event("device")));
		assert!(!watched(&event("file")));
		assert!(watched(&Event::ResourceDeleted {
			resource_type: "tag".into(),
			resource_id: Uuid::from_u128(1),
		}));
		assert!(watched(&Event::Refresh));
	}
}
