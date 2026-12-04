//! `compare`: two PNGs side by side, each under a label, in one PNG. The
//! labels are drawn from a 5x7 bitmap font kept here, so the tool depends on
//! no font being installed.

use std::path::PathBuf;

use anyhow::{bail, Context as _};
use image::{Rgba, RgbaImage};

use super::write_png;

const BACKGROUND: Rgba<u8> = Rgba([25, 25, 24, 255]);
const INK: Rgba<u8> = Rgba([235, 235, 235, 255]);
/// Space around and between the images, in pixels.
const MARGIN: u32 = 24;
/// Font pixels per glyph cell pixel.
const TEXT_SCALE: u32 = 4;
const GLYPH_W: u32 = 5;
const GLYPH_H: u32 = 7;
const LABEL_HEIGHT: u32 = GLYPH_H * TEXT_SCALE + MARGIN;

pub fn run(args: Vec<String>) -> anyhow::Result<()> {
	let mut inputs = Vec::new();
	let mut out = None;
	let mut labels = [None, None];
	let mut args = args.into_iter();
	while let Some(arg) = args.next() {
		let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
		match arg.as_str() {
			"--out" => out = Some(PathBuf::from(value()?)),
			"--label-before" => labels[0] = Some(value()?),
			"--label-after" => labels[1] = Some(value()?),
			flag if flag.starts_with("--") => bail!("unknown compare option {flag}"),
			_ => inputs.push(PathBuf::from(arg)),
		}
	}
	let [before, after] = <[PathBuf; 2]>::try_from(inputs)
		.map_err(|_| anyhow::anyhow!("compare takes exactly two PNGs: <before> <after>"))?;
	let out = out.context("compare needs --out <file.png>")?;

	let images = [&before, &after].map(|path| {
		image::open(path)
			.with_context(|| format!("read {}", path.display()))
			.map(|image| image.to_rgba8())
	});
	let [left, right] = images;
	let (left, right) = (left?, right?);
	let [left_label, right_label] = labels;
	let left_label = left_label.unwrap_or_else(|| "before".to_string());
	let right_label = right_label.unwrap_or_else(|| "after".to_string());

	let sheet = side_by_side(&left, &left_label, &right, &right_label);
	if let Some(dir) = out.parent().filter(|dir| !dir.as_os_str().is_empty()) {
		std::fs::create_dir_all(dir)?;
	}
	write_png(&sheet, &out)?;
	println!("{}", std::fs::canonicalize(&out)?.display());
	Ok(())
}

fn side_by_side(
	left: &RgbaImage,
	left_label: &str,
	right: &RgbaImage,
	right_label: &str,
) -> RgbaImage {
	// A panel is as wide as its image or its label, up to a cap, and a label
	// is cut to its panel, so it never runs into the other one.
	let panel =
		|image: &RgbaImage, label: &str| image.width().max(text_width(label).min(MAX_LABEL_WIDTH));
	let left_width = panel(left, left_label);
	let right_width = panel(right, right_label);
	let left_label = &fit(left_label, left_width);
	let right_label = &fit(right_label, right_width);
	let width = MARGIN * 3 + left_width + right_width;
	let height = MARGIN + LABEL_HEIGHT + left.height().max(right.height()) + MARGIN;
	let mut sheet = RgbaImage::from_pixel(width, height, BACKGROUND);
	let top = MARGIN + LABEL_HEIGHT;
	draw_text(&mut sheet, MARGIN, MARGIN, left_label);
	image::imageops::overlay(&mut sheet, left, i64::from(MARGIN), i64::from(top));
	let right_x = MARGIN * 2 + left_width;
	draw_text(&mut sheet, right_x, MARGIN, right_label);
	image::imageops::overlay(&mut sheet, right, i64::from(right_x), i64::from(top));
	sheet
}

/// Pixels from one glyph cell to the next.
const ADVANCE: u32 = (GLYPH_W + 1) * TEXT_SCALE;

/// The widest a label may make its panel.
const MAX_LABEL_WIDTH: u32 = 1200;

/// `text` cut to the characters that fit in `width` pixels.
fn fit(text: &str, width: u32) -> String {
	let chars = ((width + TEXT_SCALE) / ADVANCE) as usize;
	text.chars().take(chars).collect()
}

fn text_width(text: &str) -> u32 {
	(text.chars().count() as u32 * ADVANCE).saturating_sub(TEXT_SCALE)
}

fn draw_text(image: &mut RgbaImage, x: u32, y: u32, text: &str) {
	let advance = ADVANCE;
	for (index, c) in text.chars().enumerate() {
		let rows = glyph(c);
		let gx = x + index as u32 * advance;
		for (row, bits) in rows.iter().enumerate() {
			for col in 0..GLYPH_W {
				if bits & (1 << (GLYPH_W - 1 - col)) == 0 {
					continue;
				}
				for dy in 0..TEXT_SCALE {
					for dx in 0..TEXT_SCALE {
						let px = gx + col * TEXT_SCALE + dx;
						let py = y + row as u32 * TEXT_SCALE + dy;
						if px < image.width() && py < image.height() {
							image.put_pixel(px, py, INK);
						}
					}
				}
			}
		}
	}
}

/// A character's 5x7 cells, one row per byte, high bit on the left. Lower
/// case draws as upper case; anything without a glyph draws as `?`.
fn glyph(c: char) -> [u8; 7] {
	match c.to_ascii_uppercase() {
		' ' => [0, 0, 0, 0, 0, 0, 0],
		'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
		'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
		'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
		'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
		'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
		'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
		'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
		'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
		'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
		'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
		'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
		'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
		'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
		'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
		'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
		'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
		'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
		'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
		'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
		'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
		'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
		'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
		'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
		'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
		'Y' => [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
		'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
		'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
		'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
		'2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
		'3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
		'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
		'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
		'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
		'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
		'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
		'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
		'-' => [0, 0, 0, 0x1F, 0, 0, 0],
		'_' => [0, 0, 0, 0, 0, 0, 0x1F],
		'.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
		',' => [0, 0, 0, 0, 0x0C, 0x04, 0x08],
		':' => [0, 0x0C, 0x0C, 0, 0x0C, 0x0C, 0],
		'/' => [0, 0x01, 0x02, 0x04, 0x08, 0x10, 0],
		'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
		')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
		'#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
		'+' => [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0],
		'=' => [0, 0, 0x1F, 0, 0x1F, 0, 0],
		'@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
		_ => [0x0E, 0x11, 0x01, 0x02, 0x04, 0, 0x04],
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn sheet_holds_both_images_under_labels() {
		let left = RgbaImage::from_pixel(30, 20, Rgba([255, 0, 0, 255]));
		let right = RgbaImage::from_pixel(40, 10, Rgba([0, 0, 255, 255]));
		let sheet = side_by_side(&left, "a", &right, "b");
		assert_eq!(sheet.width(), MARGIN * 3 + 70);
		assert_eq!(sheet.height(), MARGIN * 2 + LABEL_HEIGHT + 20);
		let top = MARGIN + LABEL_HEIGHT;
		assert_eq!(*sheet.get_pixel(MARGIN, top), Rgba([255, 0, 0, 255]));
		assert_eq!(
			*sheet.get_pixel(MARGIN * 2 + 30, top),
			Rgba([0, 0, 255, 255])
		);
	}

	#[test]
	fn long_label_widens_its_panel() {
		let image = RgbaImage::from_pixel(10, 10, Rgba([255, 0, 0, 255]));
		let label = "a long label";
		let sheet = side_by_side(&image, label, &image, "b");
		let right_x = MARGIN * 2 + text_width(label);
		assert_eq!(sheet.width(), right_x + text_width("b") + MARGIN);
		assert_eq!(
			*sheet.get_pixel(right_x, MARGIN + LABEL_HEIGHT),
			Rgba([255, 0, 0, 255])
		);
	}

	#[test]
	fn label_width_is_capped() {
		let image = RgbaImage::from_pixel(10, 10, Rgba([255, 0, 0, 255]));
		let label = "x".repeat(4096);
		let sheet = side_by_side(&image, &label, &image, "b");
		assert_eq!(
			sheet.width(),
			MARGIN * 3 + MAX_LABEL_WIDTH + text_width("b")
		);
		assert!(text_width(&fit(&label, MAX_LABEL_WIDTH)) <= MAX_LABEL_WIDTH);
	}
}
