//! What the model reads about a file or a group of copies.
//!
//! States stay short because a decision model on a CPU spends its time on
//! input tokens: about 45 a second for Clef-Flash on eight cores. A text
//! state carries the first 1,200 characters of the extracted text, which
//! held document type accuracy on the demo library while keeping a file
//! near ten seconds. An image is scaled to 384 pixels on its long edge,
//! the size of a thumbnail tile, which costs the model about 250 tokens.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

use image::{imageops::FilterType, DynamicImage};
use sd_store::{ContentTextIndex, DecisionFile, DuplicateGroup, TextExcerpt, TextFilter};
use serde_json::{json, Value};

use super::schema::{DecisionReads, DecisionSchema, Question};

/// Characters of extracted text a state carries.
pub const TEXT_EXCERPT_CHARS: usize = 1200;

/// Long edge of the image a state carries.
pub const IMAGE_SIDE: u32 = 384;

/// A file's state and images, or why it cannot be decided.
pub enum FileState {
	Ready {
		state: Value,
		images: Vec<Vec<u8>>,
	},
	Skipped(String),
	/// The text pass has not read the file's current bytes yet and will, so
	/// the file waits for its text rather than being decided from its name.
	Waiting,
}

/// The content text a text schema reads.
pub struct TextSource<'a> {
	pub index: &'a ContentTextIndex,
	/// What the source's text pass reads, or None when the source reads no
	/// file contents. A file the pass never reads, such as one outside the
	/// deep scope, is decided from its name.
	pub pass: Option<TextFilter>,
}

/// The state for one file under `root`.
pub async fn file_state(
	schema: &DecisionSchema,
	root: &Path,
	file: &DecisionFile,
	text: Option<&TextSource<'_>>,
) -> anyhow::Result<FileState> {
	let (folder, name) = match file.external_id.rsplit_once('/') {
		Some((folder, name)) => (folder, name),
		None => ("", file.external_id.as_str()),
	};
	let mut state = json!({ "file_name": name, "folder": folder });
	match schema.reads {
		DecisionReads::Metadata => Ok(FileState::Ready {
			state,
			images: Vec::new(),
		}),
		DecisionReads::Text => {
			let read = match text {
				Some(source) => {
					source
						.index
						.text_of(
							file.record_uuid,
							file.size,
							file.mtime,
							TEXT_EXCERPT_CHARS * 4,
						)
						.await?
				}
				None => TextExcerpt::NotRead,
			};
			let excerpt = match read {
				TextExcerpt::Text(body) => {
					Some(excerpt(&body, TEXT_EXCERPT_CHARS)).filter(|excerpt| !excerpt.is_empty())
				}
				TextExcerpt::NotRead => match text
					.and_then(|source| Some((source.index, source.pass.as_ref()?)))
				{
					Some((index, filter)) if index.will_read(filter, file.record_uuid).await? => {
						return Ok(FileState::Waiting)
					}
					_ => None,
				},
				TextExcerpt::NoText => None,
			};
			// A scanned PDF has no text; its name still says a lot about it.
			state["text_excerpt"] = excerpt.map(Value::String).unwrap_or(Value::Null);
			Ok(FileState::Ready {
				state,
				images: Vec::new(),
			})
		}
		DecisionReads::Image => {
			let path = root.join(&file.external_id);
			match tokio::task::spawn_blocking(move || scaled_jpeg(&path)).await? {
				Ok(jpeg) => Ok(FileState::Ready {
					state,
					images: vec![jpeg],
				}),
				Err(reason) => Ok(FileState::Skipped(reason)),
			}
		}
	}
}

/// The state and the per-question options for a group of copies. Options
/// are `copy_1`, `copy_2` and so on, in the group's path order.
pub fn duplicate_state(
	schema: &DecisionSchema,
	group: &DuplicateGroup,
) -> (Value, BTreeMap<String, Question>) {
	let id = |index: usize| format!("copy_{}", index + 1);
	let copies: Vec<Value> = group
		.copies
		.iter()
		.enumerate()
		.map(|(index, copy)| {
			json!({
				"id": id(index),
				"path": copy.external_id,
				"modified": copy.mtime.and_then(date),
			})
		})
		.collect();
	let options: BTreeMap<String, String> = group
		.copies
		.iter()
		.enumerate()
		.map(|(index, copy)| (id(index), copy.external_id.clone()))
		.collect();
	let questions = schema
		.questions
		.iter()
		.map(|(question_id, question)| {
			let question = match question {
				Question::Choice { instructions, .. } => Question::Choice {
					instructions: instructions.clone(),
					criteria: options.clone(),
				},
				other => other.clone(),
			};
			(question_id.clone(), question)
		})
		.collect();
	(json!({ "copies": copies }), questions)
}

/// Whitespace collapsed, cut to `max` characters.
fn excerpt(text: &str, max: usize) -> String {
	text.split_whitespace()
		.flat_map(|word| [" ", word])
		.skip(1)
		.collect::<String>()
		.chars()
		.take(max)
		.collect()
}

/// Milliseconds since the epoch as a calendar date.
fn date(mtime: i64) -> Option<String> {
	chrono::DateTime::from_timestamp_millis(mtime).map(|t| t.format("%Y-%m-%d").to_string())
}

/// The image decoded through the same codecs thumbnails use, scaled down
/// and encoded as JPEG.
fn scaled_jpeg(path: &Path) -> Result<Vec<u8>, String> {
	let image = sd_images::format_image(path).map_err(|e| format!("unreadable image: {e}"))?;
	let image = if image.width().max(image.height()) > IMAGE_SIDE {
		image.resize(IMAGE_SIDE, IMAGE_SIDE, FilterType::Triangle)
	} else {
		image
	};
	let mut jpeg = Vec::new();
	DynamicImage::ImageRgb8(image.into_rgb8())
		.write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
		.map_err(|e| format!("could not encode the image: {e}"))?;
	Ok(jpeg)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_excerpt_collapses_whitespace_and_stops_at_the_cap() {
		assert_eq!(
			excerpt("  Dear   Sam,\n\n thanks\t", 100),
			"Dear Sam, thanks"
		);
		assert_eq!(excerpt("abcdef", 3), "abc");
		assert_eq!(excerpt(" \n ", 10), "");
	}
}
