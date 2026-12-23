//! The token trace: every generated value is read back from the exact
//! `file:line` it cites in the vendored CSS, and must say the same thing.

use std::fs;
use std::path::PathBuf;

use spaceui_tokens::*;

fn line(source: Source) -> String {
	let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(source.file);
	let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("reading {source}: {err}"));
	let line = text
		.lines()
		.nth(source.line as usize - 1)
		.unwrap_or_else(|| panic!("{source}: past the end of the file"));
	line.trim().to_string()
}

/// The value of `name` declared on the cited line.
fn declared(source: Source, name: &str) -> String {
	let line = line(source);
	let value = line
		.strip_prefix(&format!("{name}:"))
		.and_then(|rest| rest.strip_suffix(';'))
		.unwrap_or_else(|| panic!("{source}: `{line}` does not declare {name}"));
	value.trim().to_string()
}

fn number(text: &str) -> f32 {
	text.trim()
		.parse()
		.unwrap_or_else(|_| panic!("`{text}` is not a number"))
}

fn length(text: &str) -> Length {
	if let Some(n) = text.strip_suffix("rem") {
		Length::Rem(number(n))
	} else if let Some(n) = text.strip_suffix("px") {
		Length::Px(number(n))
	} else {
		panic!("`{text}` is not a length")
	}
}

#[test]
fn every_color_traces_to_its_line() {
	let mut checked = 0;
	for theme in ThemeName::ALL {
		for (name, token) in theme.colors().entries() {
			let Some(token) = token else { continue };
			let value = declared(token.source, &format!("--color-{name}"));
			let inner = value
				.strip_prefix("hsl(")
				.and_then(|v| v.strip_suffix(')'))
				.unwrap_or_else(|| panic!("{}: `{value}` is not hsl()", token.source));
			let channels: Vec<f32> = inner
				.split(',')
				.map(|c| number(c.trim().trim_end_matches('%')))
				.collect();
			assert_eq!(
				channels,
				[token.value.h, token.value.s, token.value.l],
				"{theme:?} {name} at {}",
				token.source
			);
			let own_file = token.source.file == theme.css_file();
			let base = token.source.file.ends_with("src/css/theme.css");
			assert!(
				own_file || base,
				"{theme:?} {name} comes from {}",
				token.source
			);
			checked += 1;
		}
	}
	assert_eq!(
		checked,
		7 * 48 + 1,
		"48 tokens per theme plus light's overlay-shade"
	);
}

#[test]
fn every_length_traces_to_its_line() {
	for token in std::iter::once(&SPACING).chain(RADII.iter()) {
		assert_eq!(
			length(&declared(token.source, token.name)),
			token.value,
			"{}",
			token.name
		);
	}
}

#[test]
fn every_text_size_traces_to_its_line() {
	for token in TEXT_SIZES {
		assert_eq!(
			length(&declared(token.size_source, token.name)),
			token.size,
			"{}",
			token.name
		);
		match (token.line_height, token.line_height_source) {
			(Some(ratio), Some(source)) => {
				let value = declared(source, &format!("{}--line-height", token.name));
				let parsed = match value
					.strip_prefix("calc(")
					.and_then(|v| v.strip_suffix(')'))
				{
					Some(inner) => {
						let (a, b) = inner.split_once('/').expect("calc(a / b)");
						number(a) / number(b)
					}
					None => number(&value),
				};
				assert_eq!(parsed, ratio, "{} line height", token.name);
			}
			(None, None) => {}
			other => panic!(
				"{}: line height and its source disagree: {other:?}",
				token.name
			),
		}
	}
}

#[test]
fn every_shadow_traces_to_its_line() {
	for token in SHADOWS {
		assert_eq!(
			declared(token.source, token.name),
			token.css,
			"{}",
			token.name
		);
	}
}
