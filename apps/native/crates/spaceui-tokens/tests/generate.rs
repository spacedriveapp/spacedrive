//! The generator for `src/generated.rs`.
//!
//! It reads the CSS vendored under `upstream/`, resolves it the way Tailwind
//! v4.1 builds its theme, and renders the result as Rust. As a test it fails
//! when the checked-in `src/generated.rs` differs from a fresh render. Set
//! `SPACEUI_TOKENS_BLESS=1` to write the fresh render instead:
//!
//! ```text
//! SPACEUI_TOKENS_BLESS=1 cargo test -p spaceui-tokens --test generate
//! ```
//!
//! Resolution follows tailwindcss 4.1.18's `Theme.add`: the `@theme default`
//! blocks of Tailwind's `theme.css` go in first, then the `@theme` block of
//! `@spacedrive/tokens`. A declaration replaces only its exact variable, so an
//! overridden `--text-sm` keeps Tailwind's `--text-sm--line-height`, and
//! `--color-*: initial` clears the whole `--color` namespace. Each theme file
//! then overrides the `--color-*` variables it declares, as its selector does
//! in the cascade.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

struct Package {
	name: &'static str,
	version: &'static str,
	integrity: &'static str,
	dir: &'static str,
}

const TOKENS: Package = Package {
	name: "@spacedrive/tokens",
	version: "0.2.3",
	integrity: "sha512-AozHOoDjyx08R7hn6mvXAxGNMobro7XjsPML59fAP6e+E/ZRiOSuDCh9s6xgUgsH+iiOBkv52Em9QAR4LT47iQ==",
	dir: "upstream/spacedrive-tokens-0.2.3",
};

const TAILWIND: Package = Package {
	name: "tailwindcss",
	version: "4.1.18",
	integrity: "sha512-4+Z+0yiYyEtUVCScyfHCxOYP06L5Ne+JiHhY2IjR2KWMIWhJOYZKLSGZaP5HkZ8+bY0cxfzwDE5uOmzFXyIwxw==",
	dir: "upstream/tailwindcss-4.1.18",
};

const TOKENS_THEME: &str = "upstream/spacedrive-tokens-0.2.3/src/css/theme.css";
const TOKENS_THEMES: &str = "upstream/spacedrive-tokens-0.2.3/src/css/themes";
const TAILWIND_THEME: &str = "upstream/tailwindcss-4.1.18/theme.css";
const OUTPUT: &str = "src/generated.rs";

macro_rules! out {
	($out:expr) => {
		$out.push('\n')
	};
	($out:expr, $($arg:tt)*) => {
		writeln!($out, $($arg)*).expect("writing to a String cannot fail")
	};
}

fn root() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
	fs::read_to_string(root().join(rel)).unwrap_or_else(|err| panic!("reading {rel}: {err}"))
}

/// One `--name: value` declaration, with the line it starts on.
struct Decl {
	name: String,
	value: String,
	line: u32,
}

/// A top-level rule: its prelude (`@theme default`, `.light, .vanilla-theme`)
/// and the declarations directly inside it. Nested rules such as `@keyframes`
/// are skipped.
struct Block {
	prelude: String,
	decls: Vec<Decl>,
}

fn collapse(text: &str) -> String {
	text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn push_decl(block: &mut Option<Block>, buf: &str, line: Option<u32>, file: &str) {
	let text = buf.trim();
	if text.is_empty() {
		return;
	}
	let line = line.expect("a non-empty buffer has a start line");
	let (name, value) = text
		.split_once(':')
		.unwrap_or_else(|| panic!("{file}:{line}: not a declaration: {text}"));
	let block = block
		.as_mut()
		.expect("a declaration at depth 1 is inside a block");
	block.decls.push(Decl {
		name: name.trim().to_string(),
		value: collapse(value),
		line,
	});
}

fn parse_css(file: &str) -> Vec<Block> {
	let text = read(file);
	let mut blocks = Vec::new();
	let mut current: Option<Block> = None;
	let mut depth = 0usize;
	let mut buf = String::new();
	let mut buf_line: Option<u32> = None;
	let mut line = 1u32;
	let mut chars = text.chars().peekable();
	while let Some(c) = chars.next() {
		if c == '/' && chars.peek() == Some(&'*') {
			chars.next();
			let mut prev = ' ';
			loop {
				let c = chars
					.next()
					.unwrap_or_else(|| panic!("{file}:{line}: unterminated comment"));
				if c == '\n' {
					line += 1;
				}
				if prev == '*' && c == '/' {
					break;
				}
				prev = c;
			}
			continue;
		}
		match c {
			'{' => {
				if depth == 0 {
					current = Some(Block {
						prelude: collapse(&buf),
						decls: Vec::new(),
					});
				}
				depth += 1;
				buf.clear();
				buf_line = None;
			}
			'}' => {
				assert!(depth > 0, "{file}:{line}: unbalanced `}}`");
				if depth == 1 {
					push_decl(&mut current, &buf, buf_line, file);
					blocks.push(current.take().expect("a block is open at depth 1"));
				}
				depth -= 1;
				buf.clear();
				buf_line = None;
			}
			';' => {
				if depth == 1 {
					push_decl(&mut current, &buf, buf_line, file);
				}
				buf.clear();
				buf_line = None;
			}
			_ => {
				if buf_line.is_none() && !c.is_whitespace() {
					buf_line = Some(line);
				}
				buf.push(c);
			}
		}
		if c == '\n' {
			line += 1;
		}
	}
	assert_eq!(depth, 0, "{file}: unbalanced braces");
	blocks
}

/// A resolved variable and the declaration it came from.
#[derive(Clone)]
struct Var {
	name: String,
	value: String,
	file: String,
	line: u32,
}

impl Var {
	fn at(&self) -> String {
		format!("{}:{}", self.file, self.line)
	}
}

/// Apply one declaration the way tailwindcss 4.1.18's `Theme.add` does.
fn apply(vars: &mut Vec<Var>, decl: Decl, file: &str) {
	assert!(
		decl.name.starts_with("--"),
		"{file}:{}: `{}` in @theme",
		decl.line,
		decl.name
	);
	if let Some(namespace) = decl.name.strip_suffix("-*") {
		assert_eq!(
			decl.value, "initial",
			"{file}:{}: namespace reset",
			decl.line
		);
		vars.retain(|var| !var.name.starts_with(namespace));
		return;
	}
	if decl.value == "initial" {
		vars.retain(|var| var.name != decl.name);
		return;
	}
	let var = Var {
		name: decl.name,
		value: decl.value,
		file: file.to_string(),
		line: decl.line,
	};
	match vars.iter_mut().find(|slot| slot.name == var.name) {
		Some(slot) => *slot = var,
		None => vars.push(var),
	}
}

/// The theme Tailwind builds for the React app, in its insertion order.
fn resolve_theme() -> Vec<Var> {
	let layers: [(&str, &[&str]); 2] = [
		(
			TAILWIND_THEME,
			&["@theme default", "@theme default inline reference"],
		),
		(TOKENS_THEME, &["@theme"]),
	];
	let mut vars = Vec::new();
	for (file, preludes) in layers {
		for block in parse_css(file) {
			assert!(
				preludes.contains(&block.prelude.as_str()),
				"{file}: unexpected rule `{}`",
				block.prelude
			);
			for decl in block.decls {
				apply(&mut vars, decl, file);
			}
		}
	}
	vars
}

struct Theme {
	stem: String,
	file: String,
	selectors: Vec<String>,
	colors: Vec<Var>,
}

impl Theme {
	fn variant(&self) -> String {
		let mut chars = self.stem.chars();
		let first = chars.next().expect("a theme file has a name");
		first.to_uppercase().chain(chars).collect()
	}

	fn konst(&self) -> String {
		self.stem.to_uppercase()
	}

	fn file_const(&self) -> String {
		format!("{}_CSS", self.konst())
	}

	fn color(&self, name: &str) -> Option<&Var> {
		self.colors
			.iter()
			.find(|var| var.name == format!("--color-{name}"))
	}
}

fn load_themes(theme: &[Var]) -> Vec<Theme> {
	let mut stems: Vec<String> = fs::read_dir(root().join(TOKENS_THEMES))
		.unwrap_or_else(|err| panic!("listing {TOKENS_THEMES}: {err}"))
		.map(|entry| entry.expect("reading a directory entry").path())
		.filter(|path| path.extension().is_some_and(|ext| ext == "css"))
		.map(|path| {
			let stem = path.file_stem().expect("a css file has a stem");
			stem.to_str()
				.expect("theme file names are UTF-8")
				.to_string()
		})
		.collect();
	stems.sort();
	let base: Vec<Var> = theme
		.iter()
		.filter(|var| var.name.starts_with("--color-"))
		.cloned()
		.collect();
	stems
		.into_iter()
		.map(|stem| {
			let file = format!("{TOKENS_THEMES}/{stem}.css");
			let blocks = parse_css(&file);
			let [block] = blocks.as_slice() else {
				panic!("{file}: expected one rule, found {}", blocks.len());
			};
			let mut colors = base.clone();
			let mut seen: Vec<&str> = Vec::new();
			for decl in &block.decls {
				let at = format!("{file}:{}", decl.line);
				assert!(
					decl.name.starts_with("--color-"),
					"{at}: `{}` is not a color",
					decl.name
				);
				assert!(
					!seen.contains(&decl.name.as_str()),
					"{at}: `{}` declared twice",
					decl.name
				);
				seen.push(&decl.name);
				let var = Var {
					name: decl.name.clone(),
					value: decl.value.clone(),
					file: file.clone(),
					line: decl.line,
				};
				match colors.iter_mut().find(|slot| slot.name == var.name) {
					Some(slot) => *slot = var,
					None => colors.push(var),
				}
			}
			Theme {
				selectors: block
					.prelude
					.split(',')
					.map(|s| s.trim().to_string())
					.collect(),
				stem,
				file,
				colors,
			}
		})
		.collect()
}

/// A plain CSS number as a Rust `f32` literal.
fn float(n: &str) -> String {
	let digits = n.strip_prefix('-').unwrap_or(n);
	let plain = digits.split('.').count() <= 2
		&& digits
			.split('.')
			.all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
	assert!(plain, "not a plain number: `{n}`");
	if n.contains('.') {
		n.to_string()
	} else {
		format!("{n}.0")
	}
}

fn hsl(var: &Var) -> [String; 3] {
	let inner = var
		.value
		.strip_prefix("hsl(")
		.and_then(|v| v.strip_suffix(')'))
		.unwrap_or_else(|| panic!("{}: expected hsl(), found `{}`", var.at(), var.value));
	let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
	let [h, s, l] = parts.as_slice() else {
		panic!("{}: expected three hsl() channels", var.at());
	};
	let percent = |p: &str| {
		let n = p
			.strip_suffix('%')
			.unwrap_or_else(|| panic!("{}: `{p}` is not a percentage", var.at()));
		float(n)
	};
	[float(h), percent(s), percent(l)]
}

fn length(var: &Var) -> String {
	if let Some(n) = var.value.strip_suffix("rem") {
		format!("Length::Rem({})", float(n))
	} else if let Some(n) = var.value.strip_suffix("px") {
		format!("Length::Px({})", float(n))
	} else {
		panic!("{}: `{}` is not a px or rem length", var.at(), var.value)
	}
}

fn ratio(var: &Var) -> String {
	match var
		.value
		.strip_prefix("calc(")
		.and_then(|v| v.strip_suffix(')'))
	{
		Some(inner) => {
			let (a, b) = inner
				.split_once('/')
				.unwrap_or_else(|| panic!("{}: expected calc(a / b)", var.at()));
			format!("{} / {}", float(a.trim()), float(b.trim()))
		}
		None => float(&var.value),
	}
}

/// Split on `sep` outside parentheses.
fn split_top_level(text: &str, sep: impl Fn(char) -> bool) -> Vec<String> {
	let mut parts = Vec::new();
	let mut part = String::new();
	let mut depth = 0usize;
	for c in text.chars() {
		match c {
			'(' => depth += 1,
			')' => depth = depth.saturating_sub(1),
			_ => {}
		}
		if depth == 0 && sep(c) {
			if !part.trim().is_empty() {
				parts.push(part.trim().to_string());
			}
			part.clear();
		} else {
			part.push(c);
		}
	}
	if !part.trim().is_empty() {
		parts.push(part.trim().to_string());
	}
	parts
}

fn shadow_layers(var: &Var) -> Vec<String> {
	split_top_level(&var.value, |c| c == ',')
		.iter()
		.map(|layer| {
			let mut inset = false;
			let mut lengths = Vec::new();
			let mut color = None;
			for token in split_top_level(layer, char::is_whitespace) {
				if token == "inset" {
					inset = true;
				} else if let Some(inner) =
					token.strip_prefix("rgb(").and_then(|t| t.strip_suffix(')'))
				{
					let (rgb, alpha) = inner
						.split_once('/')
						.unwrap_or_else(|| panic!("{}: rgb() without alpha", var.at()));
					let channels: Vec<u8> = rgb
						.split_whitespace()
						.map(|n| {
							n.parse()
								.unwrap_or_else(|_| panic!("{}: bad channel `{n}`", var.at()))
						})
						.collect();
					let [r, g, b] = channels.as_slice() else {
						panic!("{}: expected three rgb() channels", var.at());
					};
					color = Some(format!("[{r}, {g}, {b}], {}", float(alpha.trim())));
				} else if token == "0" {
					lengths.push("0.0".to_string());
				} else {
					let n = token
						.strip_suffix("px")
						.unwrap_or_else(|| panic!("{}: `{token}` is not a px length", var.at()));
					lengths.push(float(n));
				}
			}
			assert!(
				(2..=4).contains(&lengths.len()),
				"{}: a shadow layer has 2 to 4 lengths",
				var.at()
			);
			lengths.resize(4, "0.0".to_string());
			let color = color.unwrap_or_else(|| panic!("{}: shadow layer without color", var.at()));
			format!("layer({inset}, [{}], {color})", lengths.join(", "))
		})
		.collect()
}

fn shout(var: &str) -> String {
	var.trim_start_matches("--")
		.replace('-', "_")
		.to_uppercase()
}

fn file_ident(file: &str, themes: &[Theme]) -> String {
	match file {
		TOKENS_THEME => "TOKENS_THEME".to_string(),
		TAILWIND_THEME => "TAILWIND_THEME".to_string(),
		_ => themes
			.iter()
			.find(|theme| theme.file == file)
			.map(Theme::file_const)
			.unwrap_or_else(|| panic!("no constant for {file}")),
	}
}

fn source(var: &Var, themes: &[Theme]) -> String {
	format!("src({}, {})", file_ident(&var.file, themes), var.line)
}

fn check_version(package: &Package) {
	let manifest = read(&format!("{}/package.json", package.dir));
	let name = format!("\"name\": \"{}\"", package.name);
	let version = format!("\"version\": \"{}\"", package.version);
	assert!(
		manifest.contains(&name) && manifest.contains(&version),
		"{}/package.json is not {} {}",
		package.dir,
		package.name,
		package.version
	);
}

fn render_header(out: &mut String, themes: &[Theme]) {
	out!(
		out,
		"//! Generated by `tests/generate.rs` from the CSS vendored under `upstream/`."
	);
	out!(
		out,
		"//! Do not edit it by hand: change the sources, then run"
	);
	out!(
		out,
		"//! `SPACEUI_TOKENS_BLESS=1 cargo test -p spaceui-tokens --test generate`."
	);
	out!(out, "//!");
	out!(
		out,
		"//! Sources, each vendored byte for byte from its npm tarball:"
	);
	for package in [&TOKENS, &TAILWIND] {
		out!(
			out,
			"//! - `{}` {} in `{}`, npm integrity",
			package.name,
			package.version,
			package.dir
		);
		out!(out, "//!   `{}`", package.integrity);
	}
	out!(out);
	out!(out, "use crate::{{color, layer, src, ColorToken, Length, LengthToken, ShadowToken, TextToken}};");
	out!(out);
	out!(out, "const TOKENS_THEME: &str = \"{TOKENS_THEME}\";");
	out!(out, "const TAILWIND_THEME: &str = \"{TAILWIND_THEME}\";");
	for theme in themes {
		out!(
			out,
			"const {}: &str = \"{}\";",
			theme.file_const(),
			theme.file
		);
	}
}

fn render_themes(out: &mut String, theme: &[Var], themes: &[Theme]) {
	let required: Vec<&str> = theme
		.iter()
		.filter_map(|var| var.name.strip_prefix("--color-"))
		.collect();
	let mut optional: Vec<&str> = Vec::new();
	for theme in themes {
		for var in &theme.colors {
			let name = var
				.name
				.strip_prefix("--color-")
				.expect("theme colors are --color-*");
			if !required.contains(&name) && !optional.contains(&name) {
				optional.push(name);
			}
		}
	}
	let count = required.len() + optional.len();

	out!(out);
	out!(
		out,
		"/// The themes `@spacedrive/tokens` ships, one per file in `src/css/themes/`."
	);
	out!(out, "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]");
	out!(out, "pub enum ThemeName {{");
	for theme in themes {
		out!(out, "\t{},", theme.variant());
	}
	out!(out, "}}");
	out!(out);
	out!(out, "impl ThemeName {{");
	out!(out, "\tpub const ALL: [ThemeName; {}] = [", themes.len());
	for theme in themes {
		out!(out, "\t\tThemeName::{},", theme.variant());
	}
	out!(out, "\t];");
	out!(out);
	out!(
		out,
		"\t/// The theme's colors: its own declarations over the `@theme` base."
	);
	out!(out, "\tpub const fn colors(self) -> ThemeColors {{");
	out!(out, "\t\tmatch self {{");
	for theme in themes {
		out!(
			out,
			"\t\t\tThemeName::{} => ThemeColors::{},",
			theme.variant(),
			theme.konst()
		);
	}
	out!(out, "\t\t}}");
	out!(out, "\t}}");
	out!(out);
	out!(out, "\t/// The CSS selectors that turn the theme on.");
	out!(
		out,
		"\tpub const fn selectors(self) -> &'static [&'static str] {{"
	);
	out!(out, "\t\tmatch self {{");
	for theme in themes {
		let selectors: Vec<String> = theme.selectors.iter().map(|s| format!("\"{s}\"")).collect();
		out!(
			out,
			"\t\t\tThemeName::{} => &[{}],",
			theme.variant(),
			selectors.join(", ")
		);
	}
	out!(out, "\t\t}}");
	out!(out, "\t}}");
	out!(out);
	out!(
		out,
		"\t/// The theme's CSS file, relative to the crate root."
	);
	out!(out, "\tpub const fn css_file(self) -> &'static str {{");
	out!(out, "\t\tmatch self {{");
	for theme in themes {
		out!(
			out,
			"\t\t\tThemeName::{} => {},",
			theme.variant(),
			theme.file_const()
		);
	}
	out!(out, "\t\t}}");
	out!(out, "\t}}");
	out!(out, "}}");

	out!(out);
	out!(
		out,
		"/// Every `--color-*` variable, one field per variable without the `--color-`"
	);
	out!(
		out,
		"/// prefix and with `-` as `_`. A variable the `@theme` base declares is set in"
	);
	out!(
		out,
		"/// every theme; one that only some themes declare is an `Option`."
	);
	out!(out, "#[derive(Clone, Copy, Debug, PartialEq)]");
	out!(out, "pub struct ThemeColors {{");
	for name in &required {
		out!(out, "\tpub {}: ColorToken,", name.replace('-', "_"));
	}
	for name in &optional {
		out!(out, "\tpub {}: Option<ColorToken>,", name.replace('-', "_"));
	}
	out!(out, "}}");
	out!(out);
	out!(out, "impl ThemeColors {{");
	for theme in themes {
		out!(
			out,
			"\tpub const {}: ThemeColors = ThemeColors {{",
			theme.konst()
		);
		for name in &required {
			let var = theme
				.color(name)
				.expect("every theme carries the base colors");
			let [h, s, l] = hsl(var);
			let (file, line) = (file_ident(&var.file, themes), var.line);
			out!(
				out,
				"\t\t{}: color({h}, {s}, {l}, {file}, {line}),",
				name.replace('-', "_")
			);
		}
		for name in &optional {
			let field = name.replace('-', "_");
			match theme.color(name) {
				Some(var) => {
					let [h, s, l] = hsl(var);
					let (file, line) = (file_ident(&var.file, themes), var.line);
					out!(
						out,
						"\t\t{field}: Some(color({h}, {s}, {l}, {file}, {line})),"
					);
				}
				None => out!(out, "\t\t{field}: None,"),
			}
		}
		out!(out, "\t}};");
		out!(out);
	}
	out!(
		out,
		"\t/// Variable names without the `--color-` prefix, paired with their values,"
	);
	out!(out, "\t/// in declaration order.");
	out!(
		out,
		"\tpub const fn entries(&self) -> [(&'static str, Option<ColorToken>); {count}] {{"
	);
	out!(out, "\t\t[");
	for name in &required {
		out!(
			out,
			"\t\t\t(\"{name}\", Some(self.{})),",
			name.replace('-', "_")
		);
	}
	for name in &optional {
		out!(out, "\t\t\t(\"{name}\", self.{}),", name.replace('-', "_"));
	}
	out!(out, "\t\t]");
	out!(out, "\t}}");
	out!(out, "}}");
}

fn render_length(out: &mut String, var: &Var, themes: &[Theme]) {
	out!(out);
	out!(
		out,
		"pub const {}: LengthToken = LengthToken {{",
		shout(&var.name)
	);
	out!(out, "\tname: \"{}\",", var.name);
	out!(out, "\tvalue: {},", length(var));
	out!(out, "\tsource: {},", source(var, themes));
	out!(out, "}};");
}

fn render_array(out: &mut String, doc: &[&str], name: &str, ty: &str, items: &[&Var]) {
	out!(out);
	for line in doc {
		out!(out, "/// {line}");
	}
	out!(out, "pub const {name}: [{ty}; {}] = [", items.len());
	for var in items {
		out!(out, "\t{},", shout(&var.name));
	}
	out!(out, "];");
}

fn is_text_size(name: &str) -> bool {
	name.strip_prefix("--text-")
		.is_some_and(|rest| !rest.starts_with("shadow") && !rest.contains("--"))
}

fn render_scales(out: &mut String, theme: &[Var], themes: &[Theme]) {
	let find = |name: &str| theme.iter().find(|var| var.name == name);

	let spacing = find("--spacing").expect("Tailwind declares --spacing");
	out!(out);
	out!(
		out,
		"/// `--spacing`, the step every spacing utility multiplies: `p-2` is twice it."
	);
	out!(
		out,
		"pub const {}: LengthToken = LengthToken {{",
		shout(&spacing.name)
	);
	out!(out, "\tname: \"{}\",", spacing.name);
	out!(out, "\tvalue: {},", length(spacing));
	out!(out, "\tsource: {},", source(spacing, themes));
	out!(out, "}};");

	let radii: Vec<&Var> = theme
		.iter()
		.filter(|var| var.name == "--radius" || var.name.starts_with("--radius-"))
		.collect();
	for var in &radii {
		render_length(out, var, themes);
	}
	render_array(
		out,
		&[
			"Every `--radius*` variable, in the order Tailwind builds its theme. Bare",
			"`rounded` reads `--radius`.",
		],
		"RADII",
		"LengthToken",
		&radii,
	);

	for var in theme.iter().filter(|var| {
		var.name
			.strip_prefix("--text-")
			.is_some_and(|rest| !rest.starts_with("shadow") && rest.contains("--"))
	}) {
		assert!(
			var.name.ends_with("--line-height"),
			"{}: `{}` is not handled",
			var.at(),
			var.name
		);
	}
	let texts: Vec<&Var> = theme.iter().filter(|var| is_text_size(&var.name)).collect();
	for var in &texts {
		let line_height = find(&format!("{}--line-height", var.name));
		out!(out);
		out!(
			out,
			"pub const {}: TextToken = TextToken {{",
			shout(&var.name)
		);
		out!(out, "\tname: \"{}\",", var.name);
		out!(out, "\tsize: {},", length(var));
		out!(out, "\tsize_source: {},", source(var, themes));
		match line_height {
			Some(lh) => {
				out!(out, "\tline_height: Some({}),", ratio(lh));
				out!(out, "\tline_height_source: Some({}),", source(lh, themes));
			}
			None => {
				out!(out, "\tline_height: None,");
				out!(out, "\tline_height_source: None,");
			}
		}
		out!(out, "}};");
	}
	render_array(
		out,
		&["Every `--text-*` size, in the order Tailwind builds its theme."],
		"TEXT_SIZES",
		"TextToken",
		&texts,
	);

	let shadows: Vec<&Var> = theme
		.iter()
		.filter(|var| var.name == "--shadow" || var.name.starts_with("--shadow-"))
		.collect();
	for var in &shadows {
		out!(out);
		out!(
			out,
			"pub const {}: ShadowToken = ShadowToken {{",
			shout(&var.name)
		);
		out!(out, "\tname: \"{}\",", var.name);
		out!(out, "\tcss: \"{}\",", var.value);
		out!(out, "\tlayers: &[");
		for layer in shadow_layers(var) {
			out!(out, "\t\t{layer},");
		}
		out!(out, "\t],");
		out!(out, "\tsource: {},", source(var, themes));
		out!(out, "}};");
	}
	render_array(
		out,
		&[
			"Every `--shadow*` variable, in the order Tailwind builds its theme. Bare",
			"`shadow` reads `--shadow`.",
		],
		"SHADOWS",
		"ShadowToken",
		&shadows,
	);
}

fn render() -> String {
	for package in [&TOKENS, &TAILWIND] {
		check_version(package);
	}
	let theme = resolve_theme();
	let themes = load_themes(&theme);
	let mut out = String::new();
	render_header(&mut out, &themes);
	render_themes(&mut out, &theme, &themes);
	render_scales(&mut out, &theme, &themes);
	out
}

#[test]
fn generated_rs_is_fresh() {
	let fresh = render();
	assert_eq!(
		fresh,
		render(),
		"two renders differ: the generator is not deterministic"
	);
	let path = root().join(OUTPUT);
	if std::env::var_os("SPACEUI_TOKENS_BLESS").is_some() {
		fs::write(&path, &fresh).unwrap_or_else(|err| panic!("writing {OUTPUT}: {err}"));
		return;
	}
	let checked_in = fs::read_to_string(&path).unwrap_or_default();
	if checked_in != fresh {
		let first = checked_in
			.lines()
			.zip(fresh.lines())
			.position(|(a, b)| a != b)
			.unwrap_or(checked_in.lines().count().min(fresh.lines().count()));
		panic!(
			"{OUTPUT} is stale from line {}: run \
			 `SPACEUI_TOKENS_BLESS=1 cargo test -p spaceui-tokens --test generate`",
			first + 1
		);
	}
}
