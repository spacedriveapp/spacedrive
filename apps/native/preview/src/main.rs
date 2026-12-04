//! # sd-native-preview
//!
//! Renders the native app's real views to PNG, so a change to the client can
//! be looked at without anyone running it. A render starts a real `sd-daemon`
//! on a copy of a library snapshot and points the real views at it through
//! the normal client path, the same data plane the app uses. Nothing in a
//! scene is faked.
//!
//! This is a dev-only crate. It needs gpui's headless renderer, which gpui
//! builds only with its test-support feature, and keeping it out of
//! `sd-native` keeps that feature, and proptest with it, out of the app.
//!
//! Output is meant to be the same from run to run. The snapshot fixes ids,
//! names and timestamps. The daemon runs without default sources, and with no
//! client asking for `indexing.startup` it arms no watchers, so the library
//! cannot change while a scene renders. A scene is captured only once it
//! settles (the listing in, every visible tile drawn). On macOS it renders
//! through gpui's headless platform, whose clock stays at zero because the
//! harness never moves it.
//!
//! `apps/native/PREVIEWS.md` is the contract for the commands and for adding
//! a scene. Keep the two in step.

mod compare;
mod daemon;
mod headless;
mod scenes;
#[cfg(target_os = "linux")]
mod x11;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _};
use gpui::{
	div, AnyView, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
	Styled as _, Window,
};
use gpui_component::{window_border, ActiveTheme as _, ThemeMode};

use sd_client::CoreClient;
use sd_native::data::{self, FolderState};
use sd_native::grid::GridView;
use sd_native::photos::Photos;
use sd_native::source::EmptySource;
use sd_native::theme::Theme;
use sd_native::tokens::ThemeName;
use sd_native::wire::{self, SdPath};

pub use scenes::{Scene, View, SCENES};

const USAGE: &str = "\
Render the native app's views to PNG against a real daemon on a library snapshot.

Usage:
  sd-native-preview list
  sd-native-preview render --library <dir> --out <dir> [--scene <name>]...
      [--theme <name>|both]... [--viewport wide|medium|narrow|WxH]...
      [--scale 2] [--inspect] [--daemon <path>] [--timeout <secs>]
  sd-native-preview compare <before.png> <after.png> --out <file.png>
      [--label-before <text>] [--label-after <text>]

Render options:
  --library <dir>     A daemon data directory to copy and run sd-daemon on.
  --out <dir>         Where PNGs go: <scene>__<theme>__<viewport>.png.
  --scene <name>      A scene to render; repeat for more. Default: every scene.
  --theme <name>      dark, light, midnight, mocha, noir, nord, slate, or both
                      (dark and light); repeat for more. Default: both.
  --viewport <v>      wide (1280x800), medium (960x640), narrow (420x800) or
                      WxH in logical pixels; repeat for more. Default: wide.
  --scale <n>         Pixels per logical pixel. Default and only value on macOS: 2.
  --inspect           Outline every element (gpui's debug_below); adds __inspect.
  --daemon <path>     The sd-daemon to run. Default: beside this binary, then PATH.
  --timeout <secs>    How long one scene may take to settle. Default: 60.

Stdout carries one absolute path per PNG written, and nothing else.
";

const DEFAULT_SCALE: f32 = 2.0;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Named logical viewports. The headless window has a 2x backing scale, so
/// narrow renders 840x1600 pixels.
const VIEWPORTS: [(&str, (u32, u32)); 3] = [
	("wide", (1280, 800)),
	("medium", (960, 640)),
	("narrow", (420, 800)),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewport {
	/// What the file name calls it: a named viewport or `WxH`.
	pub name: String,
	/// Logical size.
	pub size: (u32, u32),
}

/// One PNG to write: a scene in a theme at a viewport.
pub struct Shot {
	pub scene: &'static Scene,
	pub theme: ThemeName,
	pub viewport: Viewport,
	pub inspect: bool,
	pub out: PathBuf,
}

/// What every shot in a run shares.
pub struct Run {
	pub shots: Vec<Shot>,
	pub scale: f32,
	pub timeout: Duration,
	pub target: Target,
}

/// The running daemon as the views reach it, and where in its library the
/// scenes' paths resolve.
pub struct Target {
	pub socket_addr: String,
	pub data_dir: PathBuf,
	/// The root of the library's first filesystem source.
	pub root: PathBuf,
	pub device_slug: String,
}

impl Target {
	/// The focus group a scene's window follows, so scenes never see each
	/// other's folders.
	fn group(scene: &Scene) -> String {
		format!("preview-{}", scene.name)
	}

	/// The path a scene's window is expected to land on.
	fn path(&self, scene: &Scene) -> Option<SdPath> {
		scene.path.map(|relative| SdPath::Physical {
			device_slug: self.device_slug.clone(),
			path: self.root.join(relative),
		})
	}
}

fn main() {
	let args: Vec<String> = std::env::args().skip(1).collect();
	if let Err(error) = run(args) {
		eprintln!("sd-native-preview: {error:#}");
		std::process::exit(1);
	}
}

fn run(args: Vec<String>) -> anyhow::Result<()> {
	let mut args = args.into_iter();
	match args.next().as_deref() {
		Some("list") => {
			for scene in SCENES {
				println!("{}\t{}", scene.name, scene.description);
			}
			Ok(())
		}
		Some("render") => render(parse_render(args.collect())?),
		Some("compare") => compare::run(args.collect()),
		Some("-h" | "--help" | "help") | None => {
			eprint!("{USAGE}");
			Ok(())
		}
		Some(other) => bail!("unknown command {other}\n\n{USAGE}"),
	}
}

struct RenderArgs {
	library: PathBuf,
	out: PathBuf,
	daemon: Option<PathBuf>,
	scenes: Vec<&'static Scene>,
	themes: Vec<ThemeName>,
	viewports: Vec<Viewport>,
	scale: f32,
	inspect: bool,
	timeout: Duration,
}

fn parse_render(args: Vec<String>) -> anyhow::Result<RenderArgs> {
	let mut library = None;
	let mut out = None;
	let mut daemon = None;
	let mut scenes: Vec<&'static Scene> = Vec::new();
	let mut themes = Vec::new();
	let mut viewports = Vec::new();
	let mut scale = DEFAULT_SCALE;
	let mut inspect = false;
	let mut timeout = DEFAULT_TIMEOUT;

	let mut args = args.into_iter();
	while let Some(flag) = args.next() {
		let mut value = || args.next().with_context(|| format!("{flag} needs a value"));
		match flag.as_str() {
			"--library" => library = Some(PathBuf::from(value()?)),
			"--out" => out = Some(PathBuf::from(value()?)),
			"--daemon" => daemon = Some(PathBuf::from(value()?)),
			"--scene" => {
				let name = value()?;
				let scene = SCENES
					.iter()
					.find(|scene| scene.name == name)
					.with_context(|| format!("no scene named {name}; `list` prints them"))?;
				if !scenes.iter().any(|seen| seen.name == scene.name) {
					scenes.push(scene);
				}
			}
			"--theme" => {
				let raw = value()?;
				let named = if raw == "both" {
					vec![ThemeName::Dark, ThemeName::Light]
				} else {
					vec![theme_named(&raw)?]
				};
				for theme in named {
					if !themes.contains(&theme) {
						themes.push(theme);
					}
				}
			}
			"--viewport" => {
				let viewport = viewport_named(&value()?)?;
				if !viewports.contains(&viewport) {
					viewports.push(viewport);
				}
			}
			"--scale" => {
				let raw = value()?;
				scale = raw
					.parse()
					.ok()
					.filter(|scale: &f32| (1.0..=4.0).contains(scale))
					.with_context(|| format!("--scale {raw}: expected a number from 1 to 4"))?;
			}
			"--inspect" => inspect = true,
			"--timeout" => {
				let raw = value()?;
				let secs: u64 = raw
					.parse()
					.with_context(|| format!("--timeout {raw}: expected whole seconds"))?;
				timeout = Duration::from_secs(secs);
			}
			other => bail!("unknown render option {other}\n\n{USAGE}"),
		}
	}
	if inspect && !cfg!(debug_assertions) {
		bail!("--inspect needs a debug build; gpui draws element outlines only there");
	}
	if scenes.is_empty() {
		scenes = SCENES.iter().collect();
	}
	if themes.is_empty() {
		themes = vec![ThemeName::Dark, ThemeName::Light];
	}
	if viewports.is_empty() {
		viewports.push(viewport_named("wide")?);
	}
	Ok(RenderArgs {
		library: library.context("render needs --library <dir>")?,
		out: out.context("render needs --out <dir>")?,
		daemon,
		scenes,
		themes,
		viewports,
		scale,
		inspect,
		timeout,
	})
}

/// The CLI name of a theme: its token set's name in lowercase.
pub fn theme_name(theme: ThemeName) -> String {
	format!("{theme:?}").to_lowercase()
}

fn theme_named(raw: &str) -> anyhow::Result<ThemeName> {
	ThemeName::ALL
		.into_iter()
		.find(|theme| theme_name(*theme) == raw)
		.with_context(|| {
			let names: Vec<String> = ThemeName::ALL.into_iter().map(theme_name).collect();
			format!(
				"unknown theme {raw}; expected both or one of {}",
				names.join(", ")
			)
		})
}

fn viewport_named(raw: &str) -> anyhow::Result<Viewport> {
	if let Some((name, size)) = VIEWPORTS.iter().find(|(name, _)| *name == raw) {
		return Ok(Viewport {
			name: name.to_string(),
			size: *size,
		});
	}
	let size = raw.split_once('x').and_then(|(w, h)| {
		let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
		((200..=4096).contains(&w) && (200..=4096).contains(&h)).then_some((w, h))
	});
	let size = size.with_context(|| {
		format!("--viewport {raw}: expected wide, medium, narrow or WxH, each from 200 to 4096")
	})?;
	Ok(Viewport {
		name: format!("{}x{}", size.0, size.1),
		size,
	})
}

/// The time views read as now during a render: 2026-12-04T00:00:00Z, the
/// demo library's reference date, so relative dates render the same on every
/// machine and every day.
const CLOCK: Duration = Duration::from_secs(1_796_342_400);

fn render(args: RenderArgs) -> anyhow::Result<()> {
	sd_native::clock::pin(std::time::UNIX_EPOCH + CLOCK);
	headless::check_scale(args.scale)?;
	#[cfg(target_os = "linux")]
	x11::configure(args.scale);

	std::fs::create_dir_all(&args.out).with_context(|| format!("create {}", args.out.display()))?;
	let out = std::fs::canonicalize(&args.out)?;
	let mut shots = Vec::new();
	for scene in &args.scenes {
		for theme in &args.themes {
			for viewport in &args.viewports {
				let suffix = if args.inspect { "__inspect" } else { "" };
				let file = format!(
					"{}__{}__{}{suffix}.png",
					scene.name,
					theme_name(*theme),
					viewport.name
				);
				shots.push(Shot {
					scene,
					theme: *theme,
					viewport: viewport.clone(),
					inspect: args.inspect,
					out: out.join(file),
				});
			}
		}
	}

	#[cfg(target_os = "linux")]
	if std::env::var_os("SD_PREVIEW_HEADLESS").is_none() {
		if std::env::var_os("DISPLAY").is_none() {
			bail!(
				"no DISPLAY; run under an X server, as apps/native/scripts/preview-linux.sh does"
			);
		}
		let sizes: Vec<_> = args
			.viewports
			.iter()
			.map(|viewport| viewport.size)
			.collect();
		x11::check_fits(&sizes, args.scale)?;
	}

	let binary = daemon::find_binary(args.daemon.clone())?;
	let runtime = tokio::runtime::Builder::new_multi_thread()
		.worker_threads(2)
		.enable_all()
		.build()?;
	let mut daemon = daemon::Daemon::start(&args.library, &binary)?;
	let target = runtime
		.block_on(prepare(&mut daemon, &shots))
		.with_context(|| format!("daemon log:\n{}", daemon.log_tail()))?;

	let run = Run {
		shots,
		scale: args.scale,
		timeout: args.timeout,
		target,
	};
	#[cfg(target_os = "linux")]
	let rendered = if std::env::var_os("SD_PREVIEW_HEADLESS").is_none() {
		x11::render(run)
	} else {
		headless::render(run)
	};
	#[cfg(not(target_os = "linux"))]
	let rendered = headless::render(run);
	let rendered = rendered.with_context(|| format!("daemon log:\n{}", daemon.log_tail()));
	drop(daemon);
	rendered
}

/// Wait for the daemon, find the library the scenes live in, and publish
/// each scene's folder into its own focus group, as an explorer would.
async fn prepare(daemon: &mut daemon::Daemon, shots: &[Shot]) -> anyhow::Result<Target> {
	let client = CoreClient::new(daemon.socket_addr.clone(), &daemon.data_dir);
	daemon.wait_ready(&client).await?;
	daemon.relocate(&client).await?;

	let status: wire::CoreStatus = wire::query(&client, &wire::CoreStatusQuery, None).await?;
	let (library_id, root) = find_source(&client).await?;
	let target = Target {
		socket_addr: daemon.socket_addr.clone(),
		data_dir: daemon.data_dir.clone(),
		root,
		device_slug: status.device_info.slug,
	};

	let mut published = Vec::new();
	for shot in shots {
		let scene = shot.scene;
		if published.contains(&scene.name) {
			continue;
		}
		published.push(scene.name);
		let Some(path) = target.path(scene) else {
			continue;
		};
		let input = wire::SetNavigationFocusInput {
			group: Some(Target::group(scene)),
			path: Some(path),
			search: None,
			library_id: Some(library_id),
			origin: Some("preview".to_string()),
		};
		wire::action(&client, &input, None)
			.await
			.with_context(|| format!("publish the folder for scene {}", scene.name))?;
	}
	Ok(target)
}

/// The first library, by name, holding a filesystem source, and that
/// source's root. Libraries the daemon makes for itself hold none.
async fn find_source(client: &CoreClient) -> anyhow::Result<(uuid::Uuid, PathBuf)> {
	let mut libraries: Vec<wire::LibraryInfo> = wire::query(
		client,
		&wire::ListLibrariesInput {
			include_stats: false,
		},
		None,
	)
	.await?;
	libraries.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
	for library in &libraries {
		let mut sources: Vec<wire::SourceInfo> = wire::query(
			client,
			&wire::ListSourcesInput {
				data_type: Some("filesystem".to_string()),
				include_hidden: false,
			},
			Some(library.id),
		)
		.await?;
		sources.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
		if let Some(root) = sources.into_iter().find_map(|source| source.root) {
			return Ok((library.id, PathBuf::from(root)));
		}
	}
	let names: Vec<&str> = libraries
		.iter()
		.map(|library| library.name.as_str())
		.collect();
	bail!(
		"no library in the snapshot has a filesystem source with a root (libraries: {})",
		names.join(", ")
	)
}

/// Make `theme` the app's theme, and gpui-component's light or dark mode to
/// match it.
fn install_theme(theme: ThemeName, cx: &mut App) {
	cx.set_global(Theme::from_tokens(theme));
	let mode = if theme == ThemeName::Light {
		ThemeMode::Light
	} else {
		ThemeMode::Dark
	};
	gpui_component::Theme::change(mode, None, cx);
}

/// The window root a scene renders under, in place of gpui-component's
/// `Root`, which the app uses. On macOS `Root::new` asks the window for its
/// native handle, and gpui's headless window has none and panics. This draws
/// what `Root` draws around a view: the theme's type, background and text
/// color inside the window border. It leaves out `Root`'s dialogs, sheets,
/// notifications, tooltips and text selection, which no scene opens.
struct SceneRoot {
	view: AnyView,
}

impl Render for SceneRoot {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		window.set_rem_size(cx.theme().font_size);
		window_border().child(
			div()
				.relative()
				.size_full()
				.font_family(cx.theme().font_family.clone())
				.bg(cx.theme().tokens.background)
				.text_color(cx.theme().foreground)
				.child(self.view.clone()),
		)
	}
}

/// Wraps a view to outline every element under it.
struct Inspect {
	view: AnyView,
}

impl Render for Inspect {
	fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
		let root = div().size_full();
		#[cfg(debug_assertions)]
		let root = root.debug_below();
		root.child(self.view.clone())
	}
}

/// Build a scene's window contents: the real view on its own data plane.
fn build_view(
	shot: &Shot,
	target: &Target,
	window: &mut Window,
	cx: &mut App,
) -> (Entity<SceneRoot>, Entity<Photos>) {
	match shot.scene.view {
		View::Photos => {
			let data = data::spawn_at(
				target.socket_addr.clone(),
				target.data_dir.clone(),
				Target::group(shot.scene),
			);
			let grid = cx.new(|cx| GridView::new(Box::new(EmptySource), false, cx));
			let photos = cx.new(|cx| Photos::new(grid, data, None, false, cx));
			let focus = photos.read(cx).focus_handle().clone();
			window.focus(&focus, cx);
			let view: AnyView = if shot.inspect {
				cx.new(|_| Inspect {
					view: photos.clone().into(),
				})
				.into()
			} else {
				photos.clone().into()
			};
			let root = cx.new(|_| SceneRoot { view });
			(root, photos)
		}
	}
}

/// How far a scene is from ready to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Progress {
	/// Still loading; the string says what it waits on.
	Waiting(String),
	/// Settled, with this many visible cells still without a tile.
	Settled { unfilled: u32 },
	/// Settled on a state no scene is meant to capture, such as a failed
	/// listing; capturing it would save the wrong view under the scene's name.
	Failed(String),
}

fn progress(photos: &Entity<Photos>, expected: &Option<SdPath>, cx: &App) -> Progress {
	let photos = photos.read(cx);
	let focus = photos.focus();
	if !focus.online {
		return Progress::Waiting("the daemon to answer".into());
	}
	if expected.is_some() && focus.path != *expected {
		return Progress::Waiting(format!("focus on {expected:?}, have {:?}", focus.path));
	}
	match &focus.folder {
		FolderState::Loading => Progress::Waiting("the listing".into()),
		FolderState::Idle if expected.is_some() => Progress::Waiting("the folder".into()),
		FolderState::Idle => Progress::Settled { unfilled: 0 },
		FolderState::Empty if expected.is_some() => Progress::Settled { unfilled: 0 },
		FolderState::Ready(_) => {
			let grid = photos.grid().read(cx);
			if photos.title().is_none() {
				Progress::Waiting("the window to take the listing".into())
			} else if !grid.settled() {
				Progress::Waiting("tiles".into())
			} else {
				Progress::Settled {
					unfilled: grid.unfilled(),
				}
			}
		}
		other => Progress::Failed(format!("the view shows {other:?}")),
	}
}

/// Watches a scene's progress frame by frame and says when to capture.
///
/// A settled scene with every visible tile drawn is captured after a short
/// quiet period. One with cells still blank waits longer, since a tile the
/// daemon names late arrives without the grid owing anything first, and is
/// captured blank only once nothing has changed for that long.
struct Settle {
	started: Instant,
	timeout: Duration,
	since: Option<(Instant, Progress)>,
	last: Progress,
}

impl Settle {
	const QUIET: Duration = Duration::from_millis(300);
	const QUIET_UNFILLED: Duration = Duration::from_secs(3);

	fn new(timeout: Duration) -> Self {
		Settle {
			started: Instant::now(),
			timeout,
			since: None,
			last: Progress::Waiting("the first frame".into()),
		}
	}

	/// Take the latest progress; true when the scene is ready to capture.
	fn observe(&mut self, progress: Progress, scene: &Scene) -> anyhow::Result<bool> {
		let now = Instant::now();
		let ready = match &progress {
			Progress::Waiting(_) => {
				self.since = None;
				false
			}
			Progress::Failed(state) => bail!("scene {}: {state}", scene.name),
			Progress::Settled { unfilled } => {
				let quiet = if *unfilled == 0 {
					Self::QUIET
				} else {
					Self::QUIET_UNFILLED
				};
				match &self.since {
					Some((at, seen)) if *seen == progress => now.duration_since(*at) >= quiet,
					_ => {
						self.since = Some((now, progress.clone()));
						false
					}
				}
			}
		};
		self.last = progress;
		if !ready && now.duration_since(self.started) > self.timeout {
			bail!(
				"scene {} did not settle in {}s; last state: {:?}",
				scene.name,
				self.timeout.as_secs(),
				self.last
			);
		}
		Ok(ready)
	}
}

/// Check the frame is the viewport at the scale, then write it as a PNG and
/// print its path.
fn save(image: &image::RgbaImage, shot: &Shot, scale: f32) -> anyhow::Result<()> {
	let (width, height) = shot.viewport.size;
	let expected = (
		(width as f32 * scale).round() as u32,
		(height as f32 * scale).round() as u32,
	);
	if image.dimensions() != expected {
		bail!(
			"{} rendered at {}x{}, expected {}x{} ({}x{} at {scale}x)",
			shot.out.display(),
			image.width(),
			image.height(),
			expected.0,
			expected.1,
			width,
			height
		);
	}
	write_png(image, &shot.out)?;
	println!("{}", shot.out.display());
	Ok(())
}

fn write_png(image: &image::RgbaImage, path: &Path) -> anyhow::Result<()> {
	image
		.save_with_format(path, image::ImageFormat::Png)
		.with_context(|| format!("write {}", path.display()))
}

/// Frames are pumped at about this rate while a scene settles.
const FRAME: Duration = Duration::from_millis(16);

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn viewports_parse() {
		assert_eq!(viewport_named("narrow").unwrap().size, (420, 800));
		assert_eq!(viewport_named("wide").unwrap().size, (1280, 800));
		let custom = viewport_named("640x480").unwrap();
		assert_eq!((custom.name.as_str(), custom.size), ("640x480", (640, 480)));
		assert!(viewport_named("10x10").is_err());
		assert!(viewport_named("huge").is_err());
	}

	#[test]
	fn themes_parse() {
		for theme in ThemeName::ALL {
			assert_eq!(theme_named(&theme_name(theme)).unwrap(), theme);
		}
		assert!(theme_named("sepia").is_err());
	}
}
