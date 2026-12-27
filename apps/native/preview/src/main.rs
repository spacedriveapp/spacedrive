//! # sd-native-preview
//!
//! Renders the native app's real views to PNG, so a change to the client can
//! be looked at without anyone running it. A render that includes a scene
//! with live data starts a real `sd-daemon` on a copy of a library snapshot,
//! on a port of its own, and points the real views at it through the normal
//! client path. Scenes come from the app's scene registry
//! (`sd_native::scenes`), one line per surface.
//!
//! This is a dev-only crate. It needs gpui's headless renderer, which gpui
//! builds only with its test-support feature, and keeping it out of
//! `sd-native` keeps that feature, and proptest with it, out of the app.
//!
//! Output is meant to be the same from run to run. The snapshot fixes ids,
//! names and timestamps. The daemon runs without default sources, and with no
//! client asking for `indexing.startup` it arms no watchers, so the library
//! cannot change while a scene renders. A scene is captured only once it
//! says it has settled. On macOS it renders
//! through gpui's headless platform, whose clock stays at zero because the
//! harness never moves it.
//!
//! `apps/native/PREVIEWS.md` is the contract for the commands and for adding
//! a scene. Keep the two in step.

mod compare;
mod daemon;
mod expect;
mod headless;
#[cfg(target_os = "linux")]
mod x11;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _};
use gpui::{
	div, AnyView, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
	Styled as _, Window,
};
use gpui_component::{window_border, ActiveTheme as _};

use sd_client::CoreClient;
use sd_native::appearance;
use sd_native_theme::ThemeName;
use sd_native_ui::scene::{Built, DaemonEnv, Progress, Scene, SceneEnv};

/// Every registered scene, in registry order.
pub fn scenes() -> &'static [Scene] {
	static SCENES: OnceLock<Vec<Scene>> = OnceLock::new();
	SCENES.get_or_init(sd_native::scenes::all)
}

const USAGE: &str = "\
Render the native app's views to PNG; scenes with live data run against a real
daemon on a library snapshot.

Usage:
  sd-native-preview list
  sd-native-preview render [--library <dir>] --out <dir> [--scene <name>]...
      [--theme <name>|both]... [--viewport wide|medium|narrow|WxH]...
      [--scale 2] [--inspect] [--daemon <path>] [--timeout <secs>]
      [--unchecked-library]
  sd-native-preview compare <before.png> <after.png> --out <file.png>
      [--label-before <text>] [--label-after <text>]

Render options:
  --library <dir>     A daemon data directory to copy and run sd-daemon on.
                      Needed when a chosen scene reads the daemon.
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
  --unchecked-library Render from a --library that is not the frozen demo
                      library. Without it the library must show that
                      library's fixed content before a live scene renders.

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
	pub env: SceneEnv,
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
			for scene in scenes() {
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
	library: Option<PathBuf>,
	out: PathBuf,
	daemon: Option<PathBuf>,
	scenes: Vec<&'static Scene>,
	themes: Vec<ThemeName>,
	viewports: Vec<Viewport>,
	scale: f32,
	inspect: bool,
	timeout: Duration,
	unchecked_library: bool,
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
	let mut unchecked_library = false;

	let mut args = args.into_iter();
	while let Some(flag) = args.next() {
		let mut value = || args.next().with_context(|| format!("{flag} needs a value"));
		match flag.as_str() {
			"--library" => library = Some(PathBuf::from(value()?)),
			"--out" => out = Some(PathBuf::from(value()?)),
			"--daemon" => daemon = Some(PathBuf::from(value()?)),
			"--scene" => {
				let name = value()?;
				let scene = crate::scenes()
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
			"--unchecked-library" => unchecked_library = true,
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
		scenes = crate::scenes().iter().collect();
	}
	if themes.is_empty() {
		themes = vec![ThemeName::Dark, ThemeName::Light];
	}
	if viewports.is_empty() {
		viewports.push(viewport_named("wide")?);
	}
	if library.is_none() && scenes.iter().any(|scene| scene.needs_daemon) {
		bail!("render needs --library <dir> for a scene that reads the daemon");
	}
	Ok(RenderArgs {
		library,
		out: out.context("render needs --out <dir>")?,
		daemon,
		scenes,
		themes,
		viewports,
		scale,
		inspect,
		timeout,
		unchecked_library,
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
	sd_native_ui::clock::pin(std::time::UNIX_EPOCH + CLOCK);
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

	let mut daemon = None;
	let mut env = SceneEnv { daemon: None };
	if let Some(library) = args
		.library
		.as_deref()
		.filter(|_| shots.iter().any(|shot| shot.scene.needs_daemon))
	{
		let binary = daemon::find_binary(args.daemon.clone())?;
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(2)
			.enable_all()
			.build()?;
		// Another process can take the port between the check and the bind;
		// a fresh instance name gives a fresh port.
		let mut attempt = 0;
		let (started, ready) = loop {
			attempt += 1;
			let mut started = daemon::Daemon::start(library, &binary)?;
			match runtime.block_on(prepare(&mut started, args.unchecked_library)) {
				Ok(ready) => break (started, ready),
				Err(error) if attempt < 3 && started.port_was_taken() => {
					eprintln!(
						"sd-native-preview: instance {} lost its port; trying another ({error:#})",
						started.instance
					);
				}
				Err(error) => {
					return Err(error)
						.with_context(|| format!("daemon log:\n{}", started.log_tail()));
				}
			}
		};
		env.daemon = Some(ready);
		daemon = Some(started);
	}

	let run = Run {
		shots,
		scale: args.scale,
		timeout: args.timeout,
		env,
	};
	#[cfg(target_os = "linux")]
	let rendered = if std::env::var_os("SD_PREVIEW_HEADLESS").is_none() {
		x11::render(run)
	} else {
		headless::render(run)
	};
	#[cfg(not(target_os = "linux"))]
	let rendered = headless::render(run);
	match daemon {
		Some(daemon) => rendered.with_context(|| format!("daemon log:\n{}", daemon.log_tail())),
		None => rendered,
	}
}

/// Wait until the daemon has opened the snapshot's library, point its source
/// at this machine's copy of the corpus, and unless `unchecked` make sure it
/// shows the frozen demo library's content.
async fn prepare(daemon: &mut daemon::Daemon, unchecked: bool) -> anyhow::Result<DaemonEnv> {
	let client = CoreClient::new(daemon.socket_addr.clone(), &daemon.data_dir);
	daemon.wait_ready(&client).await?;
	daemon.relocate(&client).await?;
	if unchecked {
		eprintln!("sd-native-preview: content check skipped (--unchecked-library)");
	} else {
		daemon.check_content(&client).await?;
	}
	Ok(DaemonEnv {
		socket_addr: daemon.socket_addr.clone(),
		data_dir: daemon.data_dir.clone(),
	})
}

/// Make `theme` the app's theme, as the app does when the system appearance
/// changes.
fn install_theme(theme: ThemeName, cx: &mut App) {
	appearance::install(theme, cx);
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

/// Build a scene's window contents: the scene's real view under the
/// harness root, and how it says it has settled.
fn build_view(
	shot: &Shot,
	env: &SceneEnv,
	window: &mut Window,
	cx: &mut App,
) -> (Entity<SceneRoot>, Built) {
	let built = (shot.scene.build)(env, window, cx);
	if let Some(focus) = &built.focus {
		window.focus(focus, cx);
	}
	let view: AnyView = if shot.inspect {
		let view = built.view.clone();
		cx.new(|_| Inspect { view }).into()
	} else {
		built.view.clone()
	};
	let root = cx.new(|_| SceneRoot { view });
	(root, built)
}

/// Watches a scene's progress frame by frame and says when to capture: once
/// it has been settled, unchanged, for a short quiet period.
struct Settle {
	started: Instant,
	timeout: Duration,
	since: Option<(Instant, Progress)>,
	last: Progress,
}

impl Settle {
	const QUIET: Duration = Duration::from_millis(300);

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
			Progress::Settled => match &self.since {
				Some((at, seen)) if *seen == progress => now.duration_since(*at) >= Self::QUIET,
				_ => {
					self.since = Some((now, progress.clone()));
					false
				}
			},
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
	fn scene_names_are_unique_and_file_safe() {
		let scenes = scenes();
		assert!(!scenes.is_empty());
		for (index, scene) in scenes.iter().enumerate() {
			assert!(
				!scene.name.is_empty()
					&& scene
						.name
						.chars()
						.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
				"scene name {:?} is not [a-z0-9-]",
				scene.name
			);
			assert!(
				scenes[..index].iter().all(|other| other.name != scene.name),
				"scene name {:?} is used twice",
				scene.name
			);
		}
	}

	#[test]
	fn themes_parse() {
		for theme in ThemeName::ALL {
			assert_eq!(theme_named(&theme_name(theme)).unwrap(), theme);
		}
		assert!(theme_named("sepia").is_err());
	}
}
