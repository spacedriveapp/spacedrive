//! The schema registry: which decisions this daemon can ask for.
//!
//! A schema is data. The built-in ones ship in `builtin.json`, and any
//! `*.json` file in `<data dir>/decisions/` adds more, one schema or an array
//! of them per file, so a new decision needs no code. A file there with a
//! built-in's id replaces the built-in. A file that does not parse or
//! validate is skipped with a warning rather than taking the registry down.
//!
//! Questions use the decision model's wire format unchanged: `type` is
//! `choice`, `score` or `noul`, `instructions` says what to decide, and
//! `criteria` names the options. That keeps a schema something a person can
//! test against the model's own documentation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;
use tracing::warn;

const BUILTIN: &str = include_str!("builtin.json");

/// Where user schemas live under the data directory.
pub fn user_schema_dir(data_dir: &Path) -> PathBuf {
	data_dir.join("decisions")
}

/// What a schema asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DecisionSubject {
	/// One file at a time.
	File,
	/// Every copy of the same bytes at once. The options of each choice
	/// question are the copies, so the schema leaves `criteria` out.
	DuplicateGroup,
}

/// What a file contributes to the state the model reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DecisionReads {
	/// The name, folder and the start of the text the content text pass
	/// extracted.
	Text,
	/// The name, folder and the image, scaled down.
	Image,
	/// Names, folders and dates only.
	Metadata,
}

/// One typed question, in the model's wire format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Question {
	/// One of several named options.
	Choice {
		instructions: String,
		/// Option id to what it means.
		#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
		criteria: BTreeMap<String, String>,
	},
	/// A level on an ordered rubric, indexed from 0.
	Score {
		instructions: String,
		criteria: Vec<String>,
	},
	/// Yes or no, answered with the probability of yes.
	Noul { instructions: String },
}

impl Question {
	pub fn instructions(&self) -> &str {
		match self {
			Question::Choice { instructions, .. }
			| Question::Score { instructions, .. }
			| Question::Noul { instructions } => instructions,
		}
	}
}

/// A named set of questions and what they are asked about.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DecisionSchema {
	/// Lowercase letters, digits and underscores.
	pub id: String,
	/// Raised whenever the questions change, so earlier answers become
	/// pending again.
	pub version: u32,
	pub title: String,
	pub subject: DecisionSubject,
	pub reads: DecisionReads,
	/// Lowercase extensions of the files a file schema reads. Empty reads
	/// every file.
	#[serde(default)]
	pub extensions: Vec<String>,
	pub questions: BTreeMap<String, Question>,
}

impl DecisionSchema {
	/// Checks what the model would otherwise reject mid-job.
	pub fn validate(&self) -> Result<(), String> {
		let slug = |s: &str| {
			!s.is_empty()
				&& s.len() <= 64
				&& s.chars()
					.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
		};
		if !slug(&self.id) {
			return Err(format!(
				"schema id '{}' must be lowercase letters, digits and underscores",
				self.id
			));
		}
		if self.version == 0 {
			return Err(format!("schema {} needs a version of 1 or more", self.id));
		}
		if self.questions.is_empty() {
			return Err(format!("schema {} asks no questions", self.id));
		}
		if self.subject == DecisionSubject::File && self.reads == DecisionReads::Metadata {
			return Err(format!(
				"schema {} reads metadata only, which is for duplicate groups",
				self.id
			));
		}
		for (id, question) in &self.questions {
			if !slug(id) {
				return Err(format!(
					"question id '{id}' in {} must be lowercase letters, digits and underscores",
					self.id
				));
			}
			if question.instructions().trim().is_empty() {
				return Err(format!("question {id} in {} has no instructions", self.id));
			}
			match (self.subject, question) {
				(DecisionSubject::File, Question::Choice { criteria, .. })
					if criteria.len() < 2 =>
				{
					return Err(format!("question {id} in {} needs two options", self.id));
				}
				(DecisionSubject::DuplicateGroup, Question::Choice { criteria, .. })
					if !criteria.is_empty() =>
				{
					return Err(format!(
						"question {id} in {} chooses among the copies, so it takes no criteria",
						self.id
					));
				}
				(
					DecisionSubject::DuplicateGroup,
					Question::Score { .. } | Question::Noul { .. },
				) => {
					return Err(format!(
						"a duplicate group schema asks choice questions only, and {id} in {} is not one",
						self.id
					));
				}
				(_, Question::Score { criteria, .. }) if criteria.len() < 2 => {
					return Err(format!("question {id} in {} needs two levels", self.id));
				}
				_ => {}
			}
		}
		Ok(())
	}
}

/// Where a schema came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", tag = "kind", content = "path")]
pub enum SchemaOrigin {
	Builtin,
	User(PathBuf),
}

/// A schema and where it was loaded from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct RegisteredSchema {
	pub schema: DecisionSchema,
	pub origin: SchemaOrigin,
}

/// The built-in schemas, then the user's, with a user schema replacing a
/// built-in of the same id.
pub async fn load_registry(data_dir: &Path) -> Vec<RegisteredSchema> {
	let mut registry: BTreeMap<String, RegisteredSchema> = builtin()
		.into_iter()
		.map(|schema| {
			(
				schema.id.clone(),
				RegisteredSchema {
					schema,
					origin: SchemaOrigin::Builtin,
				},
			)
		})
		.collect();
	for (path, schema) in user_schemas(&user_schema_dir(data_dir)).await {
		registry.insert(
			schema.id.clone(),
			RegisteredSchema {
				schema,
				origin: SchemaOrigin::User(path),
			},
		);
	}
	registry.into_values().collect()
}

/// One schema by id.
pub async fn find_schema(data_dir: &Path, id: &str) -> Option<DecisionSchema> {
	load_registry(data_dir)
		.await
		.into_iter()
		.find(|registered| registered.schema.id == id)
		.map(|registered| registered.schema)
}

pub fn builtin() -> Vec<DecisionSchema> {
	serde_json::from_str(BUILTIN).expect("builtin.json is valid")
}

async fn user_schemas(dir: &Path) -> Vec<(PathBuf, DecisionSchema)> {
	let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
		return Vec::new();
	};
	let mut files = Vec::new();
	while let Ok(Some(entry)) = entries.next_entry().await {
		let path = entry.path();
		if path.extension().is_some_and(|ext| ext == "json") {
			files.push(path);
		}
	}
	files.sort();
	let mut schemas = Vec::new();
	for path in files {
		match parse_file(&path).await {
			Ok(parsed) => schemas.extend(parsed.into_iter().map(|schema| (path.clone(), schema))),
			// One broken file leaves the other schemas usable.
			Err(error) => warn!(path = %path.display(), %error, "skipping decision schema file"),
		}
	}
	schemas
}

async fn parse_file(path: &Path) -> Result<Vec<DecisionSchema>, String> {
	let text = tokio::fs::read_to_string(path)
		.await
		.map_err(|e| e.to_string())?;
	#[derive(Deserialize)]
	#[serde(untagged)]
	enum OneOrMany {
		One(DecisionSchema),
		Many(Vec<DecisionSchema>),
	}
	let schemas = match serde_json::from_str(&text).map_err(|e| e.to_string())? {
		OneOrMany::One(schema) => vec![schema],
		OneOrMany::Many(schemas) => schemas,
	};
	for schema in &schemas {
		schema.validate()?;
	}
	Ok(schemas)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_builtin_schema_validates() {
		let schemas = builtin();
		assert_eq!(schemas.len(), 4);
		for schema in schemas {
			schema.validate().unwrap();
		}
	}

	#[tokio::test]
	async fn a_user_schema_replaces_a_builtin_and_a_broken_file_is_skipped() {
		let data = tempfile::tempdir().unwrap();
		let dir = user_schema_dir(data.path());
		tokio::fs::create_dir_all(&dir).await.unwrap();
		tokio::fs::write(
			dir.join("mine.json"),
			r#"{"id": "document_type", "version": 2, "title": "Mine", "subject": "file",
			"reads": "text", "questions": {"is_recipe": {"type": "noul", "instructions": "Is this a recipe?"}}}"#,
		)
		.await
		.unwrap();
		tokio::fs::write(dir.join("broken.json"), "{")
			.await
			.unwrap();

		let registry = load_registry(data.path()).await;
		assert_eq!(registry.len(), 4);
		let replaced = find_schema(data.path(), "document_type").await.unwrap();
		assert_eq!(replaced.version, 2);
		assert!(replaced.questions.contains_key("is_recipe"));
	}

	#[test]
	fn a_duplicate_group_schema_cannot_name_its_options() {
		let mut schema = builtin()
			.into_iter()
			.find(|s| s.id == "duplicate_keeper")
			.unwrap();
		schema.questions.insert(
			"keeper".into(),
			Question::Choice {
				instructions: "Which?".into(),
				criteria: BTreeMap::from([("a".into(), "A".into()), ("b".into(), "B".into())]),
			},
		);
		assert!(schema.validate().is_err());
	}
}
