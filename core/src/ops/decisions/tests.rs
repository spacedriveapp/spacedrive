//! The decision steps against a real source store, with a backend that
//! answers fixed probabilities, and the Ollama client against a stand-in
//! server. No model is downloaded.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use sd_store::{
	filesystem_schema, ContentTextIndex, DecisionFile, DecisionIndex, DecisionScope, FileKind,
	FileWrite, Ledger, Observation, SourceDb, SourceManager, TextDoc,
};
use uuid::Uuid;

use super::{
	backend::{Answer, Answers, BackendError, DecisionBackend, DecisionRequest, Ollama},
	decide::{Decider, Outcome},
	schema::{builtin, DecisionSchema, Question},
	state::{TextSource, IMAGE_SIDE},
};

/// Answers every question with fixed probabilities: the first option of a
/// choice gets 0.9, and every yes or no question 0.8.
#[derive(Default)]
struct FixedBackend {
	requests: Mutex<Vec<DecisionRequest>>,
}

#[async_trait]
impl DecisionBackend for FixedBackend {
	fn model(&self) -> String {
		"fixed/test".into()
	}

	async fn decide(&self, request: DecisionRequest) -> Result<Answers, BackendError> {
		let answers = request
			.questions
			.iter()
			.map(|(id, question)| {
				let spread = |options: Vec<String>| -> BTreeMap<String, f64> {
					let rest = 0.1 / (options.len() as f64 - 1.0);
					options
						.into_iter()
						.enumerate()
						.map(|(i, option)| (option, if i == 0 { 0.9 } else { rest }))
						.collect()
				};
				let answer = match question {
					Question::Choice { criteria, .. } => {
						let probabilities = spread(criteria.keys().cloned().collect());
						Answer::Choice {
							choice: criteria.keys().next().unwrap().clone(),
							probabilities,
							confidence: Some(0.8),
						}
					}
					Question::Score { criteria, .. } => Answer::Score {
						score: 0.2,
						probabilities: spread((0..criteria.len()).map(|i| i.to_string()).collect()),
						confidence: Some(0.8),
					},
					Question::Noul { .. } => Answer::Noul { noul: 0.8 },
				};
				(id.clone(), answer)
			})
			.collect();
		self.requests.lock().unwrap().push(request);
		Ok(answers)
	}
}

struct Fixture {
	dir: tempfile::TempDir,
	db: SourceDb,
	ledger: Ledger,
}

impl Fixture {
	async fn new() -> Self {
		let dir = tempfile::tempdir().unwrap();
		let manager = SourceManager::new(dir.path().join("sources"));
		let db = manager.ensure("home", &filesystem_schema()).await.unwrap();
		db.begin_sync().await.unwrap();
		let ledger = Ledger::load(db.pool()).await.unwrap();
		tokio::fs::create_dir_all(dir.path().join("root"))
			.await
			.unwrap();
		Self { dir, db, ledger }
	}

	fn source_dir(&self) -> PathBuf {
		self.dir.path().join("sources").join("home")
	}

	fn root(&self) -> PathBuf {
		self.dir.path().join("root")
	}

	async fn decisions(&self) -> DecisionIndex {
		DecisionIndex::open(&self.source_dir()).await.unwrap()
	}

	async fn text(&self) -> ContentTextIndex {
		ContentTextIndex::open(&self.source_dir()).await.unwrap()
	}

	/// Records each file, parents first, the way a walk does.
	async fn observe(&mut self, files: &[(&str, i64)]) -> Vec<Uuid> {
		let mut writes = Vec::new();
		let mut uuids = Vec::new();
		for (path, size) in files {
			let parts: Vec<&str> = path.split('/').collect();
			for depth in 1..parts.len() {
				let observation = Observation {
					kind: FileKind::Directory,
					size: 0,
					extension: None,
					..observation(&parts[..depth].join("/"), 0)
				};
				writes.push(self.write(observation));
			}
			let write = self.write(observation(path, *size));
			uuids.push(write.resolution.uuid());
			writes.push(write);
		}
		self.db.apply_files(&writes, &[], &[], None).await.unwrap();
		uuids
	}

	fn write(&mut self, observation: Observation) -> FileWrite {
		let resolution = self.ledger.resolve(&observation);
		let parent_uuid = observation
			.external_id
			.rsplit_once('/')
			.and_then(|(parent, _)| self.ledger.uuid_of(parent));
		FileWrite {
			resolution,
			parent_uuid,
			observation,
		}
	}
}

fn observation(path: &str, size: i64) -> Observation {
	Observation {
		external_id: path.to_string(),
		kind: FileKind::File,
		name: path.rsplit('/').next().unwrap_or(path).to_string(),
		size,
		mtime: 1_700_000_000_000 + size,
		created: None,
		accessed: None,
		inode: None,
		mode: Some(0o644),
		uid: None,
		gid: None,
		link_target: None,
		extension: path.rsplit_once('.').map(|(_, e)| e.to_string()),
		is_hidden: false,
		identity: None,
	}
}

fn schema(id: &str) -> DecisionSchema {
	builtin().into_iter().find(|s| s.id == id).unwrap()
}

fn scope<'a>(schema: &'a DecisionSchema, model: &'a str, under: &'a str) -> DecisionScope<'a> {
	DecisionScope {
		schema: &schema.id,
		schema_version: i64::from(schema.version),
		model,
		extensions: &schema.extensions,
		under,
		asked_before: 0,
	}
}

async fn decide_all(
	decider: &Decider<'_>,
	index: &DecisionIndex,
	root: &Path,
	files: &[DecisionFile],
	text: Option<&TextSource<'_>>,
) {
	for file in files {
		match decider.file(root, file, text).await.unwrap() {
			Outcome::Decided(rows) => index.write(&rows).await.unwrap(),
			Outcome::Skipped(row) => index.write(&[row]).await.unwrap(),
			Outcome::Waiting => panic!("{} waits for its text", file.external_id),
			Outcome::Failed(error) => panic!("{error}"),
		}
	}
}

#[tokio::test]
async fn documents_are_decided_once_and_again_after_they_change() {
	let mut f = Fixture::new().await;
	let uuids = f
		.observe(&[
			("Documents/invoice.txt", 120),
			("Documents/notes.md", 80),
			("Documents/.hidden.txt", 10),
			("Photos/cat.jpg", 5000),
		])
		.await;
	let text = f.text().await;
	text.write(&[TextDoc {
		record_uuid: uuids[0],
		size: Some(120),
		mtime: Some(1_700_000_000_120),
		extension: "txt".into(),
		kind: "text".into(),
		text: "INVOICE  No. 42\n\nAmount   due: 120.00".into(),
		truncated: false,
		skipped: None,
	}])
	.await
	.unwrap();
	// Text another extension's extractor read is not this file's text.
	let stamp = (Some(120), Some(1_700_000_000_120));
	assert!(matches!(
		text.text_of(uuids[0], stamp.0, stamp.1, "txt", 100, None)
			.await
			.unwrap(),
		sd_store::TextExcerpt::Text(_)
	));
	assert_eq!(
		text.text_of(uuids[0], stamp.0, stamp.1, "md", 100, None)
			.await
			.unwrap(),
		sd_store::TextExcerpt::NotRead
	);

	let schema = schema("document_type");
	let backend = FixedBackend::default();
	let decider = Decider::new(&schema, &backend);
	let index = f.decisions().await;
	let pending = index
		.pending(&scope(&schema, &decider.model, "Documents"), 0, 100)
		.await
		.unwrap();
	let names: Vec<&str> = pending.iter().map(|f| f.external_id.as_str()).collect();
	assert_eq!(names, ["Documents/invoice.txt", "Documents/notes.md"]);

	let caught_up = TextSource {
		index: &text,
		pass: None,
	};
	decide_all(&decider, &index, &f.root(), &pending, Some(&caught_up)).await;
	{
		let requests = backend.requests.lock().unwrap();
		assert_eq!(requests[0].state["file_name"], "invoice.txt");
		assert_eq!(requests[0].state["folder"], "Documents");
		assert_eq!(
			requests[0].state["text_excerpt"],
			"INVOICE No. 42 Amount due: 120.00"
		);
		assert!(requests[1].state["text_excerpt"].is_null());
		assert!(requests[0].images.is_empty());
	}
	assert!(index
		.pending(&scope(&schema, &decider.model, "Documents"), 0, 100)
		.await
		.unwrap()
		.is_empty());

	let stored = index.for_record(uuids[0]).await.unwrap();
	assert_eq!(stored.len(), 1);
	assert!(!stored[0].stale);
	assert_eq!(stored[0].row.model, "fixed/test");
	assert_eq!(stored[0].row.schema_version, 1);
	let answers: Answers = serde_json::from_str(&stored[0].row.answers).unwrap();
	let Answer::Choice { probabilities, .. } = &answers["doc_type"] else {
		panic!("doc_type is a choice");
	};
	assert_eq!(probabilities.len(), 7);
	assert!((probabilities.values().sum::<f64>() - 1.0).abs() < 1e-9);

	// The file grows: its answer is stale and the file is pending again.
	f.observe(&[("Documents/invoice.txt", 130)]).await;
	assert!(index.for_record(uuids[0]).await.unwrap()[0].stale);
	let again = index
		.pending(&scope(&schema, &decider.model, ""), 0, 100)
		.await
		.unwrap();
	assert_eq!(again.len(), 1);
	assert_eq!(again[0].record_uuid, uuids[0]);

	// The text index still holds the old bytes' text. A pass that reads the
	// file makes it wait; when the pass never reads it, it is decided from
	// its name even while other files wait for text, and the old text is
	// never used.
	let reads_txt = TextSource {
		index: &text,
		pass: Some(sd_store::TextFilter::everywhere(&["txt"])),
	};
	assert!(matches!(
		decider
			.file(&f.root(), &again[0], Some(&reads_txt))
			.await
			.unwrap(),
		Outcome::Waiting
	));
	let reads_md = TextSource {
		index: &text,
		pass: Some(sd_store::TextFilter::everywhere(&["md"])),
	};
	assert_eq!(
		text.pending_count(reads_md.pass.as_ref().unwrap())
			.await
			.unwrap(),
		1
	);
	let Outcome::Decided(_) = decider
		.file(&f.root(), &again[0], Some(&reads_md))
		.await
		.unwrap()
	else {
		panic!("decided from its name");
	};
	assert!(backend.requests.lock().unwrap().last().unwrap().state["text_excerpt"].is_null());

	// A new schema version or another model asks every file again.
	let mut next = schema.clone();
	next.version = 2;
	assert_eq!(
		index
			.pending(&scope(&next, &decider.model, ""), 0, 100)
			.await
			.unwrap()
			.len(),
		2
	);
	assert_eq!(
		index
			.pending(&scope(&schema, "ollama/other", ""), 0, 100)
			.await
			.unwrap()
			.len(),
		2
	);

	// A forced pass asks again about rows written before it started, and
	// the old answers stay readable until new ones replace them.
	let forced = DecisionScope {
		asked_before: i64::MAX,
		..scope(&schema, &decider.model, "Documents")
	};
	assert_eq!(index.pending_count(&forced).await.unwrap(), 2);

	// A row from a clock that ran ahead is still covered by the cutoff, and a
	// row the forced pass writes is past it.
	let mut ahead = index.for_record(uuids[1]).await.unwrap()[0].row.clone();
	ahead.refresh_mark = i64::MAX / 2;
	index.write(&[ahead]).await.unwrap();
	let cutoff = index.force_cutoff(&schema.id).await.unwrap();
	assert!(cutoff > i64::MAX / 2);
	let forced = DecisionScope {
		asked_before: cutoff,
		..scope(&schema, &decider.model, "Documents")
	};
	assert_eq!(index.pending_count(&forced).await.unwrap(), 2);
	let mut forcing = Decider::new(&schema, &backend);
	forcing.not_before = cutoff;
	let notes = index.pending(&forced, 0, 10).await.unwrap();
	let notes = notes.iter().find(|f| f.record_uuid == uuids[1]).unwrap();
	let Outcome::Decided(rows) = forcing.file(&f.root(), notes, None).await.unwrap() else {
		panic!("decided");
	};
	index.write(&rows).await.unwrap();
	assert_eq!(index.pending_count(&forced).await.unwrap(), 1);
	let rewritten = &index.for_record(uuids[1]).await.unwrap()[0].row;
	assert!(rewritten.refresh_mark >= cutoff);
	assert!(
		rewritten.decided_at < i64::MAX / 2,
		"the decision time stays true"
	);
	assert_eq!(index.for_record(uuids[1]).await.unwrap().len(), 1);
	assert_eq!(
		index
			.pending_count(&scope(&schema, &decider.model, "Documents"))
			.await
			.unwrap(),
		1
	);
}

/// Leaves one option out of every choice.
struct PartialBackend;

#[async_trait]
impl DecisionBackend for PartialBackend {
	fn model(&self) -> String {
		"partial/test".into()
	}

	async fn decide(&self, request: DecisionRequest) -> Result<Answers, BackendError> {
		Ok(request
			.questions
			.iter()
			.map(|(id, question)| {
				let answer = match question {
					Question::Choice { criteria, .. } => {
						let first = criteria.keys().next().unwrap().clone();
						Answer::Choice {
							choice: first.clone(),
							probabilities: BTreeMap::from([(first, 1.0)]),
							confidence: None,
						}
					}
					Question::Score { .. } => Answer::Score {
						score: 0.0,
						probabilities: BTreeMap::from([("0".into(), 1.0)]),
						confidence: None,
					},
					Question::Noul { .. } => Answer::Noul { noul: 1.5 },
				};
				(id.clone(), answer)
			})
			.collect())
	}
}

#[tokio::test]
async fn an_incomplete_distribution_is_never_stored() {
	let mut f = Fixture::new().await;
	f.observe(&[("Documents/notes.md", 80)]).await;
	let schema = schema("document_type");
	let decider = Decider::new(&schema, &PartialBackend);
	let index = f.decisions().await;
	let scope = scope(&schema, &decider.model, "");
	let pending = index.pending(&scope, 0, 10).await.unwrap();
	let Outcome::Failed(error) = decider.file(&f.root(), &pending[0], None).await.unwrap() else {
		panic!("a partial answer fails");
	};
	assert!(matches!(error, BackendError::Malformed(_)), "{error}");
	assert!(!error.is_fatal());
	assert_eq!(index.pending_count(&scope).await.unwrap(), 1);
}

#[tokio::test]
async fn images_are_scaled_and_unreadable_ones_are_skipped() {
	let mut f = Fixture::new().await;
	let photos = f.root().join("Photos");
	tokio::fs::create_dir_all(&photos).await.unwrap();
	let image = image::RgbImage::from_pixel(1200, 600, image::Rgb([200, 30, 30]));
	image.save(photos.join("red.png")).unwrap();
	tokio::fs::write(photos.join("broken.jpg"), b"not an image")
		.await
		.unwrap();
	let size = tokio::fs::metadata(photos.join("red.png"))
		.await
		.unwrap()
		.len() as i64;
	let uuids = f
		.observe(&[("Photos/red.png", size), ("Photos/broken.jpg", 12)])
		.await;

	let schema = schema("photo_triage");
	let backend = FixedBackend::default();
	let decider = Decider::new(&schema, &backend);
	let index = f.decisions().await;
	let pending = index
		.pending(&scope(&schema, &decider.model, "Photos"), 0, 100)
		.await
		.unwrap();
	assert_eq!(pending.len(), 2);
	decide_all(&decider, &index, &f.root(), &pending, None).await;

	{
		let requests = backend.requests.lock().unwrap();
		assert_eq!(
			requests.len(),
			1,
			"the broken image never reaches the model"
		);
		let sent = image::load_from_memory(&requests[0].images[0]).unwrap();
		assert_eq!((sent.width(), sent.height()), (IMAGE_SIDE, IMAGE_SIDE / 2));
	}
	let red = &index.for_record(uuids[0]).await.unwrap()[0].row;
	let answers: Answers = serde_json::from_str(&red.answers).unwrap();
	assert_eq!(answers["low_quality"], Answer::Noul { noul: 0.8 });
	assert!(matches!(answers["keep"], Answer::Score { .. }));
	let broken = &index.for_record(uuids[1]).await.unwrap()[0].row;
	assert!(broken.skipped.is_some());
	assert_eq!(broken.answers, "{}");
	assert!(index
		.pending(&scope(&schema, &decider.model, "Photos"), 0, 100)
		.await
		.unwrap()
		.is_empty());
}

#[tokio::test]
async fn every_copy_gets_its_probability_of_being_the_keeper() {
	let mut f = Fixture::new().await;
	let uuids = f
		.observe(&[
			("Downloads/cat (1).jpg", 30),
			("Photos/2024/cat.jpg", 30),
			("Photos/2024/dog.jpg", 31),
		])
		.await;
	let identity = |hash: &str| sd_store::ContentIdentity {
		sampled_hash: Some(hash.to_string()),
		integrity_hash: None,
		size: Some(30),
		kind: None,
		kind_name: None,
	};
	for (uuid, hash) in [(uuids[0], "aaaa"), (uuids[1], "aaaa"), (uuids[2], "bbbb")] {
		f.db.set_content_identity(uuid, &identity(hash))
			.await
			.unwrap();
	}

	let schema = schema("duplicate_keeper");
	let backend = FixedBackend::default();
	let decider = Decider::new(&schema, &backend);
	let index = f.decisions().await;
	// Asking about Photos still brings in the copy in Downloads.
	let groups = index
		.pending_duplicates(&scope(&schema, &decider.model, "Photos"), "", 100)
		.await
		.unwrap();
	assert_eq!(groups.len(), 1);
	let copies: Vec<&str> = groups[0]
		.copies
		.iter()
		.map(|c| c.external_id.as_str())
		.collect();
	assert_eq!(copies, ["Downloads/cat (1).jpg", "Photos/2024/cat.jpg"]);

	let Outcome::Decided(rows) = decider.group(&groups[0]).await.unwrap() else {
		panic!("the group is decided");
	};
	index.write(&rows).await.unwrap();
	{
		let requests = backend.requests.lock().unwrap();
		let Question::Choice { criteria, .. } = &requests[0].questions["keeper"] else {
			panic!("keeper is a choice");
		};
		assert_eq!(criteria["copy_1"], "Downloads/cat (1).jpg");
		assert_eq!(criteria["copy_2"], "Photos/2024/cat.jpg");
		assert_eq!(
			requests[0].state["copies"][1]["path"],
			"Photos/2024/cat.jpg"
		);
	}
	let keeper = |uuid| {
		let index = &index;
		async move {
			let row = &index.for_record(uuid).await.unwrap()[0].row;
			let answers: Answers = serde_json::from_str(&row.answers).unwrap();
			answers["keeper"].clone()
		}
	};
	assert_eq!(keeper(uuids[0]).await, Answer::Noul { noul: 0.9 });
	assert_eq!(keeper(uuids[1]).await, Answer::Noul { noul: 0.1 });
	let all = scope(&schema, &decider.model, "");
	assert_eq!(index.pending_duplicate_count(&all).await.unwrap(), 0);
	let stale = |uuid| {
		let index = &index;
		async move { index.for_record(uuid).await.unwrap()[0].stale }
	};
	assert!(!stale(uuids[1]).await);

	// A hidden copy is never part of a group.
	let more = f
		.observe(&[(".Trash/cat.jpg", 30), ("Backup/cat.jpg", 30)])
		.await;
	f.db.set_content_identity(more[0], &identity("aaaa"))
		.await
		.unwrap();
	assert_eq!(index.pending_duplicate_count(&all).await.unwrap(), 0);

	// A copy joining makes the group's answers stale and pending again.
	f.db.set_content_identity(more[1], &identity("aaaa"))
		.await
		.unwrap();
	assert!(stale(uuids[1]).await);
	let groups = index.pending_duplicates(&all, "", 100).await.unwrap();
	assert_eq!(groups.len(), 1);
	assert_eq!(groups[0].copies.len(), 3);

	// Once it leaves, the answers given for the two copies hold again; when
	// a second one leaves, the remaining copy is no duplicate at all.
	f.db.set_content_identity(more[1], &identity("cccc"))
		.await
		.unwrap();
	assert!(!stale(uuids[1]).await);
	assert_eq!(index.pending_duplicate_count(&all).await.unwrap(), 0);
	f.db.set_content_identity(uuids[0], &identity("dddd"))
		.await
		.unwrap();
	assert!(stale(uuids[1]).await);
}

#[tokio::test]
async fn the_ollama_client_speaks_systemone_and_reports_a_missing_model() {
	use axum::{http::StatusCode, routing::post, Json, Router};

	let seen: std::sync::Arc<Mutex<Option<serde_json::Value>>> = Default::default();
	let app = Router::new().route(
		"/v1/systemone",
		post({
			let seen = seen.clone();
			move |Json(body): Json<serde_json::Value>| async move {
				let model = body["model"].as_str().unwrap_or_default().to_string();
				*seen.lock().unwrap() = Some(body);
				if model != "clef-flash" {
					return (
						StatusCode::NOT_FOUND,
						Json(serde_json::json!({ "error": format!("model '{model}' not found") })),
					);
				}
				(
					StatusCode::OK,
					Json(serde_json::json!({
						"model": "clef-flash",
						"answers": {
							"kind": {"type": "choice", "choice": "receipt",
								"probabilities": {"receipt": 0.93, "other": 0.07}, "confidence": 0.86},
							"blurry": {"type": "noul", "noul": 0.12}
						},
						"usage": {"input_tokens": 300, "output_tokens": 0}
					})),
				)
			}
		}),
	);
	// Whatever listens on the port can try to send the request elsewhere.
	let app = app.route(
		"/redirect/v1/systemone",
		post(|| async {
			(
				StatusCode::TEMPORARY_REDIRECT,
				[(
					axum::http::header::LOCATION,
					"http://192.0.2.1:11434/v1/systemone",
				)],
			)
		}),
	);
	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
	let endpoint = format!("http://{}", listener.local_addr().unwrap());
	tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

	let questions = BTreeMap::from([
		(
			"kind".to_string(),
			Question::Choice {
				instructions: "What is it?".into(),
				criteria: BTreeMap::from([
					("receipt".into(), "A receipt".into()),
					("other".into(), "Anything else".into()),
				]),
			},
		),
		(
			"blurry".to_string(),
			Question::Noul {
				instructions: "Is it blurry?".into(),
			},
		),
	]);
	let request = DecisionRequest {
		state: serde_json::json!({ "file_name": "scan.jpg" }),
		images: vec![vec![0xff, 0xd8, 0xff]],
		questions: questions.clone(),
	};
	let backend = Ollama::new(&endpoint, "clef-flash").unwrap();
	assert_eq!(backend.model(), "ollama/clef-flash");
	let answers = backend.decide(request.clone()).await.unwrap();
	assert_eq!(answers["blurry"], Answer::Noul { noul: 0.12 });
	let body = seen.lock().unwrap().clone().unwrap();
	assert_eq!(body["images"][0], "/9j/");
	assert_eq!(body["questions"]["kind"]["type"], "choice");
	assert_eq!(
		body["questions"]["kind"]["criteria"]["receipt"],
		"A receipt"
	);
	assert_eq!(body["state"]["file_name"], "scan.jpg");

	let missing = Ollama::new(&endpoint, "not-pulled").unwrap();
	let error = missing.decide(request).await.unwrap_err();
	assert!(error.is_fatal(), "{error}");
	assert!(error.to_string().contains("ollama pull not-pulled"));

	let redirected = Ollama::new(&format!("{endpoint}/redirect/"), "clef-flash").unwrap();
	let error = redirected
		.decide(DecisionRequest {
			state: serde_json::json!({}),
			images: Vec::new(),
			questions: questions.clone(),
		})
		.await
		.unwrap_err();
	assert!(
		matches!(&error, BackendError::Rejected(message) if message.starts_with("307")),
		"{error}"
	);

	let unreachable = Ollama::new("http://127.0.0.1:9", "clef-flash").unwrap();
	let error = unreachable
		.decide(DecisionRequest {
			state: serde_json::json!({}),
			images: Vec::new(),
			questions,
		})
		.await
		.unwrap_err();
	assert!(matches!(error, BackendError::Unreachable { .. }));
}
