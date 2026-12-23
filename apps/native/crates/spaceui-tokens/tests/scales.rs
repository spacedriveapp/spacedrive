//! The scale constants, asserted against the values `theme.css` declares.
//!
//! The expected values are written out here by hand from the cited lines, so
//! a change upstream or in the generator shows up as a failing assertion.
//! `T` is `upstream/tailwindcss-4.1.18/theme.css`, the Tailwind v4.1 defaults;
//! `S` is `upstream/spacedrive-tokens-0.2.3/src/css/theme.css`, which
//! overrides some of them.

use spaceui_tokens::*;

const T: &str = "upstream/tailwindcss-4.1.18/theme.css";
const S: &str = "upstream/spacedrive-tokens-0.2.3/src/css/theme.css";

fn at(file: &'static str, line: u32) -> Source {
	Source { file, line }
}

#[test]
fn spacing() {
	assert_eq!(SPACING.value, Length::Rem(0.25));
	assert_eq!(SPACING.value.px(), 4.0);
	assert_eq!(SPACING.source, at(T, 277));
}

#[test]
fn radii() {
	let expected = [
		("--radius-xs", Length::Rem(0.125), at(T, 349)),
		("--radius-sm", Length::Rem(0.25), at(T, 350)),
		("--radius-md", Length::Px(6.0), at(S, 70)),
		("--radius-lg", Length::Px(8.0), at(S, 69)),
		("--radius-xl", Length::Rem(0.75), at(T, 353)),
		("--radius-2xl", Length::Rem(1.0), at(T, 354)),
		("--radius-3xl", Length::Rem(1.5), at(T, 355)),
		("--radius-4xl", Length::Rem(2.0), at(T, 356)),
		("--radius", Length::Rem(0.25), at(T, 460)),
		("--radius-window", Length::Px(10.0), at(S, 68)),
	];
	let actual: Vec<_> = RADII.iter().map(|r| (r.name, r.value, r.source)).collect();
	assert_eq!(actual, expected);
	assert_eq!(RADIUS_MD.value.px(), 6.0);
	assert_eq!(RADIUS_XL.value.px(), 12.0);
}

#[test]
fn text_sizes_and_line_heights() {
	let tw = |line| Some(at(T, line));
	// (name, size, size source, line height, line height source)
	let expected = [
		(
			"--text-xs",
			Length::Rem(0.75),
			at(S, 78),
			Some(1.0 / 0.75),
			tw(300),
		),
		(
			"--text-sm",
			Length::Rem(0.8),
			at(S, 79),
			Some(1.25 / 0.875),
			tw(302),
		),
		(
			"--text-base",
			Length::Rem(1.0),
			at(S, 80),
			Some(1.5 / 1.0),
			tw(304),
		),
		(
			"--text-lg",
			Length::Rem(1.125),
			at(S, 81),
			Some(1.75 / 1.125),
			tw(306),
		),
		(
			"--text-xl",
			Length::Rem(1.25),
			at(S, 82),
			Some(1.75 / 1.25),
			tw(308),
		),
		(
			"--text-2xl",
			Length::Rem(1.5),
			at(S, 83),
			Some(2.0 / 1.5),
			tw(310),
		),
		(
			"--text-3xl",
			Length::Rem(1.875),
			at(S, 84),
			Some(2.25 / 1.875),
			tw(312),
		),
		(
			"--text-4xl",
			Length::Rem(2.25),
			at(S, 85),
			Some(2.5 / 2.25),
			tw(314),
		),
		(
			"--text-5xl",
			Length::Rem(3.0),
			at(S, 86),
			Some(1.0),
			tw(316),
		),
		(
			"--text-6xl",
			Length::Rem(4.0),
			at(S, 87),
			Some(1.0),
			tw(318),
		),
		(
			"--text-7xl",
			Length::Rem(5.0),
			at(S, 88),
			Some(1.0),
			tw(320),
		),
		(
			"--text-8xl",
			Length::Rem(6.0),
			at(T, 321),
			Some(1.0),
			tw(322),
		),
		(
			"--text-9xl",
			Length::Rem(8.0),
			at(T, 323),
			Some(1.0),
			tw(324),
		),
		("--text-tiny", Length::Rem(0.7), at(S, 77), None, None),
	];
	let actual: Vec<_> = TEXT_SIZES
		.iter()
		.map(|t| {
			(
				t.name,
				t.size,
				t.size_source,
				t.line_height,
				t.line_height_source,
			)
		})
		.collect();
	assert_eq!(actual, expected);
	// Spacedrive's 0.8rem small text keeps Tailwind's 1.25rem line box ratio.
	assert_eq!(TEXT_SM.size.px(), 12.8);
	assert_eq!(TEXT_XS.size.px(), 12.0);
	assert_eq!(TEXT_TINY.size.px(), 11.2);
}

#[test]
fn shadows() {
	let black = |a| Rgba {
		r: 0,
		g: 0,
		b: 0,
		a,
	};
	let l = |x, y, blur, spread, a| ShadowLayer {
		inset: false,
		x,
		y,
		blur,
		spread,
		color: black(a),
	};
	let expected: [(&str, Vec<ShadowLayer>, Source); 9] = [
		(
			"--shadow-2xs",
			vec![l(0.0, 1.0, 0.0, 0.0, 0.05)],
			at(T, 358),
		),
		("--shadow-xs", vec![l(0.0, 1.0, 2.0, 0.0, 0.05)], at(T, 359)),
		(
			"--shadow-sm",
			vec![l(0.0, 1.0, 3.0, 0.0, 0.1), l(0.0, 1.0, 2.0, -1.0, 0.1)],
			at(T, 360),
		),
		(
			"--shadow-md",
			vec![l(0.0, 4.0, 6.0, -1.0, 0.1), l(0.0, 2.0, 4.0, -2.0, 0.1)],
			at(T, 361),
		),
		(
			"--shadow-lg",
			vec![l(0.0, 10.0, 15.0, -3.0, 0.1), l(0.0, 4.0, 6.0, -4.0, 0.1)],
			at(T, 362),
		),
		(
			"--shadow-xl",
			vec![l(0.0, 20.0, 25.0, -5.0, 0.1), l(0.0, 8.0, 10.0, -6.0, 0.1)],
			at(T, 363),
		),
		(
			"--shadow-2xl",
			vec![l(0.0, 25.0, 50.0, -12.0, 0.25)],
			at(T, 364),
		),
		(
			"--shadow",
			vec![l(0.0, 1.0, 3.0, 0.0, 0.1), l(0.0, 1.0, 2.0, -1.0, 0.1)],
			at(T, 457),
		),
		(
			"--shadow-inner",
			vec![ShadowLayer {
				inset: true,
				..l(0.0, 2.0, 4.0, 0.0, 0.05)
			}],
			at(T, 458),
		),
	];
	let actual: Vec<_> = SHADOWS
		.iter()
		.map(|s| (s.name, s.layers.to_vec(), s.source))
		.collect();
	assert_eq!(actual, expected);
}

#[test]
fn rem_resolves_against_16px() {
	assert_eq!(ROOT_FONT_SIZE_PX, 16.0);
	assert_eq!(Length::Rem(1.5).px(), 24.0);
	assert_eq!(Length::Px(10.0).px(), 10.0);
}
