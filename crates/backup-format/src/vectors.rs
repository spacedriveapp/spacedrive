//! The vector set: deterministic inputs, every output byte, and a checker.
//!
//! [`generate`] builds every vector file in memory from fixed labels, so the
//! files under `vectors/` are reproducible on any platform. [`verify`] reads
//! those files back and checks them through the public API the way a second
//! implementation would: names hash to their objects, objects open under
//! their keys and positions, signatures verify, and the negative cases fail.
//!
//! Keys come from [`test_key`] and randomness from [`SeededEntropy`]. Both
//! are plain BLAKE3 of a public label, so every key here is public.

use std::{collections::BTreeMap, io::Cursor, path::Path};

use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use x25519_dalek::StaticSecret;

use crate::{
	canonical::{canonicalize, Canonical},
	chunk::{self, Chunking},
	entropy::SeededEntropy,
	hash,
	ids::{
		hex, DeviceId, DriveId, Epoch, FileVersionId, Incarnation, ObjectName, Timestamp, Version,
	},
	keys::{derive, derive_file, test_key, Keyring, SecretKey},
	model::{
		ChunkListSegment, ChunkRef, ChunkState, DeviceEntry, DeviceList, DeviceListKind, DirEntry,
		DirectoryNode, FileKind, FileManifest, RootBasis, RootKind, RootRecord,
	},
	object::{self, IndexAad, SealedObject, DEFAULT_DECOMPRESSION_CAP},
	recovery, sign,
	wrap::{self, WrapBinding},
	FormatError, SPEC_VERSION,
};

pub const DRIVE_ID: &str = "01938a5e-7c3b-7d4e-8f12-3456789abcde";
pub const CREATED_AT: &str = "2026-11-24T08:00:00.000Z";
const LAPTOP: &str = "laptop";
const PHONE: &str = "phone";

/// Plaintext of `len` bytes where byte `i` is `i mod 251`.
pub fn pattern(len: usize) -> Vec<u8> {
	(0..len).map(|i| (i % 251) as u8).collect()
}

/// `len` bytes of the seeded stream for `label`.
pub fn seeded_bytes(label: &str, len: usize) -> Vec<u8> {
	use crate::entropy::Entropy;
	let mut out = vec![0u8; len];
	SeededEntropy::new(label).fill(&mut out);
	out
}

struct Device {
	id: DeviceId,
	signing: SigningKey,
	wrapping: StaticSecret,
}

impl Device {
	fn new(id: &str) -> Self {
		Self {
			id: DeviceId::new(id).expect("fixture id"),
			signing: SigningKey::from_bytes(test_key(&format!("{id} signing")).expose()),
			wrapping: StaticSecret::from(*test_key(&format!("{id} wrapping")).expose()),
		}
	}

	fn entry(&self) -> DeviceEntry {
		DeviceEntry {
			device_id: self.id.clone(),
			signing_public_key: self.signing.verifying_key().to_bytes(),
			wrapping_public_key: wrap::wrapping_public_key(&self.wrapping),
			role: None,
			expires_at: None,
		}
	}
}

struct Fixture {
	drive: DriveId,
	ring: Keyring,
	file_key: SecretKey,
	laptop: Device,
	phone: Device,
	created_at: Timestamp,
}

impl Fixture {
	fn new() -> Self {
		let mut ring = Keyring::new();
		ring.insert(Epoch(1), test_key("drive key epoch 1"));
		ring.insert(Epoch(2), test_key("drive key epoch 2"));
		Self {
			drive: DriveId::parse(DRIVE_ID).expect("fixture drive id"),
			ring,
			file_key: test_key("file key"),
			laptop: Device::new(LAPTOP),
			phone: Device::new(PHONE),
			created_at: Timestamp::parse(CREATED_AT).expect("fixture time"),
		}
	}

	fn epoch1(&self) -> &SecretKey {
		self.ring.get(Epoch(1)).expect("epoch 1")
	}
}

fn sealed(s: &SealedObject) -> Value {
	json!({ "name": s.name.to_string(), "object_hex": hex(&s.bytes), "object_len": s.bytes.len() })
}

fn text(c: &Canonical) -> String {
	String::from_utf8(c.as_bytes().to_vec()).expect("canonical JSON is UTF-8")
}

fn file_manifest(f: &Fixture, chunks: &[SealedObject], plain: &[Vec<u8>]) -> FileManifest {
	let all = plain.concat();
	FileManifest {
		format: SPEC_VERSION,
		kind: FileKind,
		file_version_id: FileVersionId(
			test_key("file version id").expose()[..16]
				.try_into()
				.expect("16"),
		),
		previous_file_version_id: None,
		created_at: f.created_at.clone(),
		author_device_id: f.laptop.id.clone(),
		size: all.len() as u64,
		content_hash: hash::confirmed_hash(all.as_slice()).expect("in memory"),
		candidate_hash: hash::candidate_hash(Cursor::new(&all), all.len() as u64)
			.expect("in memory"),
		chunking: chunk::plan_chunking(all.len() as u64),
		chunks: Some(
			chunks
				.iter()
				.zip(plain)
				.map(|(c, p)| ChunkRef {
					name: c.name,
					size: p.len() as u64,
					state: ChunkState::Durable,
				})
				.collect(),
		),
		segments: None,
		pending_expires_at: None,
		related: Vec::new(),
		metadata: Default::default(),
	}
}

fn device_list(
	f: &Fixture,
	version: u32,
	parent: Option<ObjectName>,
	devices: Vec<DeviceEntry>,
	root_basis: Option<RootBasis>,
) -> DeviceList {
	let mut list = DeviceList {
		format: SPEC_VERSION,
		kind: DeviceListKind,
		drive_id: f.drive,
		incarnation: Incarnation(1),
		version: Version(version),
		parent_hash: parent,
		created_at: f.created_at.clone(),
		author_device_id: f.laptop.id.clone(),
		devices,
		recovers: None,
		repairs: None,
		root_basis,
		signature: None,
	};
	sign::sign_device_list(&f.laptop.signing, &mut list).expect("fixture list signs");
	list
}

fn root_record(
	f: &Fixture,
	version: u32,
	prior: Option<ObjectName>,
	list: (&DeviceList, ObjectName),
	root: ObjectName,
) -> RootRecord {
	let mut record = RootRecord {
		format: SPEC_VERSION,
		kind: RootKind,
		drive_id: f.drive,
		incarnation: Incarnation(1),
		version: Version(version),
		parent_version: (version > 1).then(|| Version(version - 1)),
		prior_root_hash: prior,
		created_at: f.created_at.clone(),
		author_device_id: f.laptop.id.clone(),
		key_epoch: Epoch(1),
		authority_epoch: 0,
		authority_holder: None,
		device_list_version: list.0.version,
		device_list_hash: list.1,
		min_client_version: "2.0.0".into(),
		root,
		supersedes: None,
		signature: None,
	};
	sign::sign_root(&f.laptop.signing, &mut record).expect("fixture root signs");
	record
}

fn signed_entry(
	f: &Fixture,
	label: &str,
	record_json: Canonical,
	message: Canonical,
	signature: &Option<String>,
	aad: IndexAad,
) -> (Value, SealedObject) {
	let object = object::seal_index(
		&derive(f.epoch1()),
		Epoch(1),
		aad,
		&record_json,
		&mut SeededEntropy::new(label),
	);
	let value = json!({
		"entropy_label": label,
		"aad_hex": hex(&aad.encode()),
		"signed_message": text(&message),
		"signature": signature,
		"plaintext": text(&record_json),
		"object": sealed(&object),
	});
	(value, object)
}

/// Every vector file, by file name.
pub fn generate() -> BTreeMap<String, Value> {
	let f = Fixture::new();
	let mut files = BTreeMap::new();

	let e1 = derive(f.epoch1());
	let e2 = derive(f.ring.get(Epoch(2)).expect("epoch 2"));
	let fsub = derive_file(&f.file_key);
	let device_keys = |d: &Device| {
		json!({
			"device_id": d.id.as_str(),
			"signing_seed_label": format!("{} signing", d.id),
			"signing_seed_hex": hex(d.signing.as_bytes()),
			"signing_public_hex": hex(&d.signing.verifying_key().to_bytes()),
			"wrapping_secret_label": format!("{} wrapping", d.id),
			"wrapping_secret_hex": hex(&d.wrapping.to_bytes()),
			"wrapping_public_hex": hex(&wrap::wrapping_public_key(&d.wrapping)),
		})
	};
	files.insert(
		"keys.json".into(),
		json!({
			"description": "Test keys. Each is BLAKE3 of the test vector prefix followed by its label. Public; never use for a real drive.",
			"test_vector_prefix": crate::domain::TEST_VECTOR_PREFIX,
			"drive_id": DRIVE_ID,
			"drive_keys": [
				{ "epoch": 1, "label": "drive key epoch 1", "key_hex": hex(f.epoch1().expose()),
				  "k_index_hex": hex(e1.index.expose()), "k_filekey_hex": hex(e1.file_key_wrap.expose()), "k_name_hex": hex(e1.name.expose()) },
				{ "epoch": 2, "label": "drive key epoch 2", "key_hex": hex(f.ring.get(Epoch(2)).expect("epoch 2").expose()),
				  "k_index_hex": hex(e2.index.expose()), "k_filekey_hex": hex(e2.file_key_wrap.expose()), "k_name_hex": hex(e2.name.expose()) },
			],
			"file_key": { "label": "file key", "key_hex": hex(f.file_key.expose()),
				"f_chunk_hex": hex(fsub.chunk.expose()), "f_nonce_hex": hex(fsub.nonce.expose()), "f_manifest_hex": hex(fsub.manifest.expose()) },
			"devices": [device_keys(&f.laptop), device_keys(&f.phone)],
		}),
	);

	let placeholder = DriveId::parse("01938a5e-7c3b-7d4e-8f12-3456789abcde").expect("placeholder");
	let aad = |a: IndexAad| hex(&a.encode());
	files.insert(
		"aad.json".into(),
		json!({
			"drive_id": DRIVE_ID,
			"incarnation": 1,
			"root_v42": aad(IndexAad::Root { drive: placeholder, incarnation: Incarnation(1), version: Version(42) }),
			"device_list_v5": aad(IndexAad::DeviceList { drive: placeholder, incarnation: Incarnation(1), version: Version(5) }),
			"device_list_child_of_v5": aad(IndexAad::DeviceList { drive: placeholder, incarnation: Incarnation(1), version: Version(6) }),
			"directory": aad(IndexAad::Directory { drive: placeholder }),
		}),
	);

	let plain = vec![
		b"Spacedrive test vector chunk 0\n".to_vec(),
		b"Spacedrive test vector chunk 1\n".to_vec(),
		pattern(1000),
	];
	let chunks: Vec<SealedObject> = plain.iter().map(|p| chunk::seal_chunk(&fsub, p)).collect();
	let chunk_vectors: Vec<Value> = plain
		.iter()
		.zip(&chunks)
		.map(|(p, c)| {
			json!({
				"plaintext_hex": hex(p),
				"synthetic_nonce_hex": hex(&chunk::chunk_nonce(&fsub, p)),
				"object": sealed(c),
			})
		})
		.collect();
	files.insert(
		"chunks.json".into(),
		json!({
			"file_key_label": "file key",
			"aad": "spacedrive chunk v1",
"chunks": chunk_vectors,
			"negative": [
				{ "case": "flipped ciphertext bit", "object_index": 2, "flip_byte": 30, "expect": "decrypt" },
				{ "case": "name of another chunk", "object_index": 0, "use_name_of": 1, "expect": "name_mismatch" },
			],
		}),
	);

	let cdc_input = seeded_bytes("cdc input", 6 * 1024 * 1024 + 123);
	let cdc_cuts: Vec<usize> = chunk::cut(
		cdc_input.as_slice(),
		&chunk::plan_chunking(cdc_input.len() as u64),
	)
	.map(|c| c.expect("in memory").len())
	.collect();
	let fixed_len = 2 * chunk::FIXED_SIZE as usize + 3;
	let fixed_cuts: Vec<usize> = chunk::cut(
		pattern(fixed_len).as_slice(),
		&Chunking::Fixed {
			size: chunk::FIXED_SIZE,
		},
	)
	.map(|c| c.expect("in memory").len())
	.collect();
	let plans: Vec<Value> = [0u64, 1, chunk::CDC_THRESHOLD, chunk::CDC_THRESHOLD + 1]
		.iter()
		.map(|&size| json!({ "size": size, "chunking": chunk::plan_chunking(size) }))
		.collect();
	files.insert(
		"chunking.json".into(),
		json!({
			"fastcdc": "fastcdc crate v2020 algorithm, normalization level 1, default gear table (seed 0); provisional",
"plans": plans,
			"cdc": { "input": { "seeded_label": "cdc input", "len": cdc_input.len() },
				"input_blake3_hex": hex(blake3::hash(&cdc_input).as_bytes()), "chunk_lengths": cdc_cuts },
			"fixed": { "input": { "pattern": "i mod 251", "len": fixed_len }, "size": chunk::FIXED_SIZE, "chunk_lengths": fixed_cuts },
		}),
	);

	let hashes: Vec<Value> = [0usize, 1000, 102_400, 102_401, 1024 * 1024 + 7]
		.iter()
		.map(|&len| {
			let data = pattern(len);
			let confirmed = hash::confirmed_hash(data.as_slice()).expect("in memory");
			let candidate =
				hash::candidate_hash(Cursor::new(&data), len as u64).expect("in memory");
			json!({
				"input": { "pattern": "i mod 251", "len": len },
				"confirmed_hex": hex(&confirmed.0),
				"candidate_hex": candidate.map(|c| hex(&c.0)),
			})
		})
		.collect();
	files.insert("hashes.json".into(), json!({ "hashes": hashes }));

	let manifest = file_manifest(&f, &chunks, &plain);
	let manifest_json = canonicalize(&manifest).expect("manifest canonicalizes");
	let manifest_object = object::seal_file_manifest(
		&e1,
		Epoch(1),
		&f.drive,
		&f.file_key,
		&manifest_json,
		&mut SeededEntropy::new("file manifest"),
	);
	files.insert(
		"file_manifest.json".into(),
		json!({
			"entropy_label": "file manifest",
			"epoch": 1,
			"plaintext": text(&manifest_json),
			"key_slot_aad_hex": hex(&[crate::domain::AAD_FILE_KEY, f.drive.as_bytes(), &1u32.to_be_bytes()].concat()),
			"object": sealed(&manifest_object),
		}),
	);

	let segment = ChunkListSegment {
		format: SPEC_VERSION,
		kind: crate::model::ChunkListKind,
		first_chunk: 16_384,
		chunks: vec![ChunkRef {
			name: chunks[2].name,
			size: 1000,
			state: ChunkState::Durable,
		}],
	};
	let segment_json = canonicalize(&segment).expect("segment canonicalizes");
	let segment_object =
		object::seal_chunk_list(&fsub, &segment_json, &mut SeededEntropy::new("chunk list"));
	files.insert(
		"chunk_list.json".into(),
		json!({ "entropy_label": "chunk list", "plaintext": text(&segment_json), "object": sealed(&segment_object) }),
	);

	let directory = DirectoryNode::with_entries(vec![DirEntry::File {
		name: "notes.md".into(),
		file_manifest: manifest_object.name,
		file_version_id: manifest.file_version_id,
		size: manifest.size,
		modified_at: f.created_at.clone(),
		mode: 420,
		pending: false,
	}]);
	let directory_json = canonicalize(&directory).expect("directory canonicalizes");
	let directory_aad = IndexAad::Directory { drive: f.drive };
	let directory_object = object::seal_index(
		&e1,
		Epoch(1),
		directory_aad,
		&directory_json,
		&mut SeededEntropy::new("directory"),
	);
	files.insert(
		"directory.json".into(),
		json!({
			"entropy_label": "directory",
			"aad_hex": hex(&directory_aad.encode()),
			"plaintext": text(&directory_json),
			"object": sealed(&directory_object),
		}),
	);

	let list_aad = |version| IndexAad::DeviceList {
		drive: f.drive,
		incarnation: Incarnation(1),
		version: Version(version),
	};
	let root_aad = |version| IndexAad::Root {
		drive: f.drive,
		incarnation: Incarnation(1),
		version: Version(version),
	};
	let mut list_entries = Vec::new();
	let mut root_entries = Vec::new();

	let list1 = device_list(&f, 1, None, vec![f.laptop.entry()], None);
	let (v, list1_object) = signed_entry(
		&f,
		"device list 1",
		canonicalize(&list1).expect("list"),
		sign::device_list_message(&list1).expect("list"),
		&list1.signature,
		list_aad(1),
	);
	list_entries.push(v);

	let root1 = root_record(
		&f,
		1,
		None,
		(&list1, list1_object.name),
		directory_object.name,
	);
	let (v, root1_object) = signed_entry(
		&f,
		"root 1",
		canonicalize(&root1).expect("root"),
		sign::root_message(&root1).expect("root"),
		&root1.signature,
		root_aad(1),
	);
	root_entries.push(v);

	let list2 = device_list(
		&f,
		2,
		Some(list1_object.name),
		vec![f.laptop.entry(), f.phone.entry()],
		None,
	);
	let (v, list2_object) = signed_entry(
		&f,
		"device list 2",
		canonicalize(&list2).expect("list"),
		sign::device_list_message(&list2).expect("list"),
		&list2.signature,
		list_aad(2),
	);
	list_entries.push(v);

	let root2 = root_record(
		&f,
		2,
		Some(root1_object.name),
		(&list2, list2_object.name),
		directory_object.name,
	);
	let (v, root2_object) = signed_entry(
		&f,
		"root 2",
		canonicalize(&root2).expect("root"),
		sign::root_message(&root2).expect("root"),
		&root2.signature,
		root_aad(2),
	);
	root_entries.push(v);

	let list3 = device_list(
		&f,
		3,
		Some(list2_object.name),
		vec![f.laptop.entry()],
		Some(RootBasis {
			version: Version(2),
			hash: root2_object.name,
		}),
	);
	let (v, _) = signed_entry(
		&f,
		"device list 3",
		canonicalize(&list3).expect("list"),
		sign::device_list_message(&list3).expect("list"),
		&list3.signature,
		list_aad(3),
	);
	list_entries.push(v);

	files.insert(
		"device_list.json".into(),
		json!({
			"description": "Version 1 lists the laptop, version 2 adds the phone, version 3 removes it with a root basis. All signed by the laptop, sealed at epoch 1, incarnation 1.",
			"versions": list_entries,
			"negative": [
				{ "case": "version 2 opened at the position of version 3", "version_index": 1, "aad_version": 3, "expect": "decrypt" },
				{ "case": "version 2 opened as incarnation 2", "version_index": 1, "aad_incarnation": 2, "expect": "decrypt" },
			],
		}),
	);
	files.insert(
		"root.json".into(),
		json!({
			"description": "Root 1 cites device list 1, root 2 cites device list 2 and chains to root 1. Signed by the laptop.",
			"versions": root_entries,
			"negative": [
				{ "case": "root 1 replayed as version 2", "version_index": 0, "aad_version": 2, "expect": "decrypt" },
				{ "case": "root 1 replayed as incarnation 2", "version_index": 0, "aad_incarnation": 2, "expect": "decrypt" },
			],
		}),
	);

	let wrapped: Vec<Value> = [1u32, 2]
		.iter()
		.map(|&incarnation| {
			let binding = WrapBinding {
				drive: &f.drive,
				incarnation: Incarnation(incarnation),
				epoch: Epoch(1),
				recipient: &f.phone.id,
			};
			let label = format!("wrap incarnation {incarnation}");
			let record = wrap::wrap_drive_key(
				binding,
				f.epoch1(),
				&wrap::wrapping_public_key(&f.phone.wrapping),
				&f.laptop.id,
				&f.laptop.signing,
				&mut SeededEntropy::new(&label),
			)
			.expect("fixture wrap");
			json!({
				"entropy_label": label,
				"path": format!("keys/{incarnation}/{}/1", f.phone.id),
				"hpke_info_hex": hex(&binding.info()),
				"signed_message_hex": hex(&binding.signed_message(&wrap::wrapping_public_key(&f.phone.wrapping), &record.wrapped_key)),
				"record": serde_json::to_value(&record).expect("record"),
			})
		})
		.collect();
	files.insert(
		"wrapped_key.json".into(),
		json!({
			"description": "Epoch 1 of the drive key wrapped by the laptop to the phone, under two incarnations.",
			"suite": "HPKE base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20Poly1305",
			"wrapped": wrapped,
		}),
	);

	let rk = test_key("recovery key");
	let mut ring2 = Keyring::new();
	ring2.insert(Epoch(1), test_key("incarnation 2 drive key epoch 1"));
	let blobs: Vec<Value> = [(1u32, &f.ring), (2, &ring2)]
		.iter()
		.map(|&(incarnation, ring)| {
			let label = format!("recovery incarnation {incarnation}");
			let blob = recovery::seal_recovery(
				&rk,
				&f.drive,
				Incarnation(incarnation),
				ring,
				&mut SeededEntropy::new(&label),
			)
			.expect("fixture recovery");
			json!({
				"entropy_label": label,
				"path": format!("recovery/{incarnation}/{}", blob.recovery_key_id),
				"keyring_plaintext": String::from_utf8(recovery::serialize_keyring(ring).expect("keyring").to_vec()).expect("utf-8"),
				"record": serde_json::to_value(&blob).expect("record"),
			})
		})
		.collect();
	files.insert(
		"recovery.json".into(),
		json!({
			"recovery_key_label": "recovery key",
			"recovery_key_hex": hex(rk.expose()),
			"phrase": recovery::rk_to_phrase(&rk).as_str(),
			"recovery_key_id": recovery::recovery_key_id(&rk),
			"keyring_serialization": "provisional",
			"blobs": blobs,
		}),
	);

	files.insert(
		"drive_name.json".into(),
		json!({
			"entropy_label": "drive name",
			"name": "Footage",
			"encoded": object::seal_drive_name(&e1, Epoch(1), &f.drive, "Footage", &mut SeededEntropy::new("drive name")),
		}),
	);

	files.insert(
		"ids.json".into(),
		json!({
			"drive_ids": {
				"valid": [DRIVE_ID],
				"invalid": [
					"01938A5E-7c3b-7d4e-8f12-3456789abcde",
					"01938a5e-7c3b-4d4e-8f12-3456789abcde",
					"01938a5e-7c3b-7d4e-cf12-3456789abcde",
					"01938a5e7c3b7d4e8f123456789abcde",
				],
			},
			"device_ids": {
				"grammar": "provisional: 1 to 64 of [a-z0-9_-]",
				"valid": ["laptop", "a", "x".repeat(64), "dev_01-a"],
				"invalid": ["", "Laptop", "dev/1", "dev 1", "x".repeat(65)],
			},
		}),
	);

	files
}

/// Writes every vector file into `dir` as pretty JSON with a trailing newline.
pub fn write(dir: &Path) -> std::io::Result<()> {
	std::fs::create_dir_all(dir)?;
	for (name, value) in generate() {
		let mut text = serde_json::to_string_pretty(&value).map_err(std::io::Error::other)?;
		text.push('\n');
		std::fs::write(dir.join(name), text)?;
	}
	Ok(())
}

/// Reads a vector directory back as JSON values.
pub fn read(dir: &Path) -> std::io::Result<BTreeMap<String, Value>> {
	let mut files = BTreeMap::new();
	for entry in std::fs::read_dir(dir)? {
		let path = entry?.path();
		if path.extension().and_then(|e| e.to_str()) != Some("json") {
			continue;
		}
		let name = path
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or_default()
			.to_owned();
		let value =
			serde_json::from_slice(&std::fs::read(&path)?).map_err(std::io::Error::other)?;
		files.insert(name, value);
	}
	Ok(files)
}

type Check = fn(&Fixture, &Value) -> Result<(), String>;
/// An opened version: its name, its object bytes and its plaintext.
type Opened = (ObjectName, Vec<u8>, Vec<u8>);

fn unhex(text: &str) -> Result<Vec<u8>, String> {
	if !text.len().is_multiple_of(2) {
		return Err("odd hex length".into());
	}
	(0..text.len())
		.step_by(2)
		.map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|e| e.to_string()))
		.collect()
}

fn s<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
	v[key]
		.as_str()
		.ok_or_else(|| format!("missing string {key}"))
}

fn object_of(v: &Value) -> Result<(ObjectName, Vec<u8>), String> {
	let o = &v["object"];
	let name = ObjectName::parse(s(o, "name")?).map_err(|e| e.to_string())?;
	let bytes = unhex(s(o, "object_hex")?)?;
	object::check_name(&name, &bytes).map_err(|e| e.to_string())?;
	Ok((name, bytes))
}

fn expect_error(result: Result<Vec<u8>, FormatError>, expect: &str) -> Result<(), String> {
	let matches = matches!(
		(&result, expect),
		(Err(FormatError::Decrypt), "decrypt") | (Err(FormatError::NameMismatch), "name_mismatch")
	);
	if matches {
		Ok(())
	} else {
		Err(format!("expected {expect}, got {result:?}"))
	}
}

/// Checks a vector directory the way an independent reader would. Returns
/// one line per failed check; an empty list means the set conforms.
pub fn verify(files: &BTreeMap<String, Value>) -> Vec<String> {
	let checks: [(&str, Check); 14] = [
		("keys.json", verify_keys),
		("aad.json", verify_aad),
		("ids.json", verify_ids),
		("chunk_list.json", verify_chunk_list),
		("drive_name.json", verify_drive_name),
		("chunks.json", verify_chunks),
		("chunking.json", verify_chunking),
		("hashes.json", verify_hashes),
		("file_manifest.json", verify_manifest),
		("directory.json", verify_directory),
		("device_list.json", verify_device_lists),
		("root.json", verify_roots),
		("wrapped_key.json", verify_wrapped),
		("recovery.json", verify_recovery),
	];
	let f = Fixture::new();
	let mut failures = Vec::new();
	for (name, check) in checks {
		match files.get(name) {
			Some(v) => {
				if let Err(e) = check(&f, v) {
					failures.push(format!("{name}: {e}"));
				}
			}
			None => failures.push(format!("{name}: missing")),
		}
	}
	failures
}

fn verify_chunks(f: &Fixture, v: &Value) -> Result<(), String> {
	let fsub = derive_file(&f.file_key);
	let chunks = v["chunks"].as_array().ok_or("chunks")?;
	let objects: Vec<_> = chunks.iter().map(object_of).collect::<Result<_, _>>()?;
	for (c, (name, bytes)) in chunks.iter().zip(&objects) {
		let plain = chunk::open_chunk(&fsub, name, bytes).map_err(|e| e.to_string())?;
		if plain != unhex(s(c, "plaintext_hex")?)? {
			return Err("plaintext differs".into());
		}
	}
	for n in v["negative"].as_array().ok_or("negative")? {
		let i = n["object_index"].as_u64().ok_or("index")? as usize;
		let (mut name, mut bytes) = objects[i].clone();
		if let Some(at) = n["flip_byte"].as_u64() {
			bytes[at as usize] ^= 1;
			name = object::name_of(&bytes);
		}
		if let Some(other) = n["use_name_of"].as_u64() {
			name = objects[other as usize].0;
		}
		expect_error(chunk::open_chunk(&fsub, &name, &bytes), s(n, "expect")?)?;
	}
	Ok(())
}

fn verify_chunking(_: &Fixture, v: &Value) -> Result<(), String> {
	let input = seeded_bytes(
		"cdc input",
		v["cdc"]["input"]["len"].as_u64().ok_or("len")? as usize,
	);
	if hex(blake3::hash(&input).as_bytes()) != s(&v["cdc"], "input_blake3_hex")? {
		return Err("seeded input differs".into());
	}
	let cuts: Vec<Value> = chunk::cut(input.as_slice(), &chunk::plan_chunking(input.len() as u64))
		.map(|c| c.map(|c| json!(c.len())))
		.collect::<Result<_, _>>()
		.map_err(|e| e.to_string())?;
	if Value::Array(cuts) != v["cdc"]["chunk_lengths"] {
		return Err("cdc cut points differ".into());
	}
	let fixed = &v["fixed"];
	let size =
		u32::try_from(fixed["size"].as_u64().ok_or("fixed size")?).map_err(|e| e.to_string())?;
	Chunking::Fixed { size }
		.validate()
		.map_err(|e| e.to_string())?;
	let data = pattern(fixed["input"]["len"].as_u64().ok_or("fixed len")? as usize);
	let cuts: Vec<Value> = chunk::cut(data.as_slice(), &Chunking::Fixed { size })
		.map(|c| c.map(|c| json!(c.len())))
		.collect::<Result<_, _>>()
		.map_err(|e| e.to_string())?;
	if Value::Array(cuts) != fixed["chunk_lengths"] {
		return Err("fixed cut points differ".into());
	}
	for plan in v["plans"].as_array().ok_or("plans")? {
		let size = plan["size"].as_u64().ok_or("plan size")?;
		if json!(chunk::plan_chunking(size)) != plan["chunking"] {
			return Err(format!("plan for {size} bytes differs"));
		}
	}
	Ok(())
}

fn verify_keys(f: &Fixture, v: &Value) -> Result<(), String> {
	for k in v["drive_keys"].as_array().ok_or("drive_keys")? {
		let key = test_key(s(k, "label")?);
		let sub = derive(&key);
		let expected = [
			("key_hex", hex(key.expose())),
			("k_index_hex", hex(sub.index.expose())),
			("k_filekey_hex", hex(sub.file_key_wrap.expose())),
			("k_name_hex", hex(sub.name.expose())),
		];
		for (field, value) in expected {
			if s(k, field)? != value {
				return Err(format!("drive key {field} differs"));
			}
		}
	}
	let fk = &v["file_key"];
	let key = test_key(s(fk, "label")?);
	let sub = derive_file(&key);
	let expected = [
		("key_hex", hex(key.expose())),
		("f_chunk_hex", hex(sub.chunk.expose())),
		("f_nonce_hex", hex(sub.nonce.expose())),
		("f_manifest_hex", hex(sub.manifest.expose())),
	];
	for (field, value) in expected {
		if s(fk, field)? != value {
			return Err(format!("file key {field} differs"));
		}
	}
	let devices = v["devices"].as_array().ok_or("devices")?;
	if devices.len() != 2 {
		return Err("expected two devices".into());
	}
	for (d, fixture) in devices.iter().zip([&f.laptop, &f.phone]) {
		let signing = SigningKey::from_bytes(test_key(s(d, "signing_seed_label")?).expose());
		let wrapping = StaticSecret::from(*test_key(s(d, "wrapping_secret_label")?).expose());
		let ok = s(d, "device_id")? == fixture.id.as_str()
			&& s(d, "signing_seed_hex")? == hex(signing.as_bytes())
			&& s(d, "signing_public_hex")? == hex(&signing.verifying_key().to_bytes())
			&& s(d, "wrapping_secret_hex")? == hex(&wrapping.to_bytes())
			&& s(d, "wrapping_public_hex")? == hex(&wrap::wrapping_public_key(&wrapping));
		if !ok {
			return Err(format!("device {} keys differ", fixture.id));
		}
	}
	Ok(())
}

fn verify_aad(f: &Fixture, v: &Value) -> Result<(), String> {
	let drive = DriveId::parse(s(v, "drive_id")?).map_err(|e| e.to_string())?;
	let incarnation = Incarnation(v["incarnation"].as_u64().ok_or("incarnation")? as u32);
	let expected = [
		(
			"root_v42",
			IndexAad::Root {
				drive,
				incarnation,
				version: Version(42),
			},
		),
		(
			"device_list_v5",
			IndexAad::DeviceList {
				drive,
				incarnation,
				version: Version(5),
			},
		),
		(
			"device_list_child_of_v5",
			IndexAad::DeviceList {
				drive,
				incarnation,
				version: Version(6),
			},
		),
		("directory", IndexAad::Directory { drive }),
	];
	for (field, aad) in expected {
		if s(v, field)? != hex(&aad.encode()) {
			return Err(format!("{field} differs"));
		}
	}
	if drive != f.drive {
		return Err("drive id differs".into());
	}
	Ok(())
}

fn verify_ids(_: &Fixture, v: &Value) -> Result<(), String> {
	let list = |group: &str, kind: &str| -> Result<Vec<String>, String> {
		v[group][kind]
			.as_array()
			.ok_or(format!("{group}.{kind}"))?
			.iter()
			.map(|x| {
				x.as_str()
					.map(str::to_owned)
					.ok_or(format!("{group}.{kind} entry"))
			})
			.collect()
	};
	for id in list("drive_ids", "valid")? {
		DriveId::parse(&id).map_err(|_| format!("drive id {id} rejected"))?;
	}
	for id in list("drive_ids", "invalid")? {
		if DriveId::parse(&id).is_ok() {
			return Err(format!("drive id {id} accepted"));
		}
	}
	for id in list("device_ids", "valid")? {
		DeviceId::new(id.clone()).map_err(|_| format!("device id {id} rejected"))?;
	}
	for id in list("device_ids", "invalid")? {
		if DeviceId::new(id.clone()).is_ok() {
			return Err(format!("device id {id} accepted"));
		}
	}
	Ok(())
}

fn verify_chunk_list(f: &Fixture, v: &Value) -> Result<(), String> {
	let (name, bytes) = object_of(v)?;
	let body = object::open_chunk_list(
		&derive_file(&f.file_key),
		&name,
		&bytes,
		DEFAULT_DECOMPRESSION_CAP,
	)
	.map_err(|e| e.to_string())?;
	if body != s(v, "plaintext")?.as_bytes() {
		return Err("plaintext differs".into());
	}
	crate::canonical::parse::<ChunkListSegment>(&body).map_err(|e| e.to_string())?;
	Ok(())
}

fn verify_drive_name(f: &Fixture, v: &Value) -> Result<(), String> {
	let name =
		object::open_drive_name(&f.ring, &f.drive, s(v, "encoded")?).map_err(|e| e.to_string())?;
	if name != s(v, "name")? {
		return Err("name differs".into());
	}
	Ok(())
}

fn verify_hashes(_: &Fixture, v: &Value) -> Result<(), String> {
	for h in v["hashes"].as_array().ok_or("hashes")? {
		let len = h["input"]["len"].as_u64().ok_or("len")? as usize;
		let data = pattern(len);
		let confirmed = hash::confirmed_hash(data.as_slice()).map_err(|e| e.to_string())?;
		let candidate =
			hash::candidate_hash(Cursor::new(&data), len as u64).map_err(|e| e.to_string())?;
		if hex(&confirmed.0) != s(h, "confirmed_hex")?
			|| json!(candidate.map(|c| hex(&c.0))) != h["candidate_hex"]
		{
			return Err(format!("hash of {len} bytes differs"));
		}
	}
	Ok(())
}

fn verify_manifest(f: &Fixture, v: &Value) -> Result<(), String> {
	let (name, bytes) = object_of(v)?;
	let (key, body) =
		object::open_file_manifest(&f.ring, &f.drive, &name, &bytes, DEFAULT_DECOMPRESSION_CAP)
			.map_err(|e| e.to_string())?;
	if key != f.file_key || body != s(v, "plaintext")?.as_bytes() {
		return Err("file key or body differs".into());
	}
	let manifest: FileManifest = crate::canonical::parse(&body).map_err(|e| e.to_string())?;
	manifest.validate().map_err(|e| e.to_string())
}

fn verify_directory(f: &Fixture, v: &Value) -> Result<(), String> {
	let (name, bytes) = object_of(v)?;
	let body = object::open_index(
		&f.ring,
		&name,
		&bytes,
		IndexAad::Directory { drive: f.drive },
		DEFAULT_DECOMPRESSION_CAP,
	)
	.map_err(|e| e.to_string())?;
	let node: DirectoryNode = crate::canonical::parse(&body).map_err(|e| e.to_string())?;
	node.validate().map_err(|e| e.to_string())
}

fn open_versions(f: &Fixture, v: &Value, root: bool) -> Result<Vec<Opened>, String> {
	let mut out = Vec::new();
	for (i, entry) in v["versions"]
		.as_array()
		.ok_or("versions")?
		.iter()
		.enumerate()
	{
		let (name, bytes) = object_of(entry)?;
		let version = Version(i as u32 + 1);
		let aad = if root {
			IndexAad::Root {
				drive: f.drive,
				incarnation: Incarnation(1),
				version,
			}
		} else {
			IndexAad::DeviceList {
				drive: f.drive,
				incarnation: Incarnation(1),
				version,
			}
		};
		if hex(&aad.encode()) != s(entry, "aad_hex")? {
			return Err("aad differs".into());
		}
		let body = object::open_index(&f.ring, &name, &bytes, aad, DEFAULT_DECOMPRESSION_CAP)
			.map_err(|e| e.to_string())?;
		if body != s(entry, "plaintext")?.as_bytes() {
			return Err("plaintext differs".into());
		}
		out.push((name, bytes, body));
	}
	for n in v["negative"].as_array().ok_or("negative")? {
		let (name, bytes, _) = &out[n["version_index"].as_u64().ok_or("index")? as usize];
		let version = Version(
			n["aad_version"]
				.as_u64()
				.unwrap_or(n["version_index"].as_u64().unwrap_or(0) + 1) as u32,
		);
		let incarnation = Incarnation(n["aad_incarnation"].as_u64().unwrap_or(1) as u32);
		let aad = if root {
			IndexAad::Root {
				drive: f.drive,
				incarnation,
				version,
			}
		} else {
			IndexAad::DeviceList {
				drive: f.drive,
				incarnation,
				version,
			}
		};
		expect_error(
			object::open_index(&f.ring, name, bytes, aad, DEFAULT_DECOMPRESSION_CAP),
			s(n, "expect")?,
		)?;
	}
	Ok(out)
}

fn verify_device_lists(f: &Fixture, v: &Value) -> Result<(), String> {
	let key = f.laptop.signing.verifying_key();
	let mut parent: Option<ObjectName> = None;
	for (name, _, body) in open_versions(f, v, false)? {
		let list: DeviceList = crate::canonical::parse(&body).map_err(|e| e.to_string())?;
		list.validate().map_err(|e| e.to_string())?;
		if list.parent_hash != parent {
			return Err(format!("version {} parent hash", list.version.0));
		}
		sign::verify_device_list(&list, &key).map_err(|e| e.to_string())?;
		parent = Some(name);
	}
	Ok(())
}

fn verify_roots(f: &Fixture, v: &Value) -> Result<(), String> {
	let key = f.laptop.signing.verifying_key();
	let mut prior: Option<ObjectName> = None;
	for (name, _, body) in open_versions(f, v, true)? {
		let root: RootRecord = crate::canonical::parse(&body).map_err(|e| e.to_string())?;
		root.validate().map_err(|e| e.to_string())?;
		if root.prior_root_hash != prior {
			return Err(format!("root {} prior hash", root.version.0));
		}
		sign::verify_root(&root, &key).map_err(|e| e.to_string())?;
		let tampered = RootRecord {
			authority_epoch: root.authority_epoch + 1,
			..root.clone()
		};
		if sign::verify_root(&tampered, &key).is_ok() {
			return Err("a changed field still verifies".into());
		}
		prior = Some(name);
	}
	Ok(())
}

fn verify_wrapped(f: &Fixture, v: &Value) -> Result<(), String> {
	for w in v["wrapped"].as_array().ok_or("wrapped")? {
		let record: crate::model::WrappedKey =
			serde_json::from_value(w["record"].clone()).map_err(|e| e.to_string())?;
		let binding = WrapBinding {
			drive: &f.drive,
			incarnation: record.incarnation,
			epoch: record.epoch,
			recipient: &f.phone.id,
		};
		let key = wrap::unwrap_drive_key(
			&record,
			binding,
			&f.phone.wrapping,
			&f.laptop.signing.verifying_key(),
		)
		.map_err(|e| e.to_string())?;
		if &key != f.epoch1() {
			return Err("unwrapped key differs".into());
		}
	}
	Ok(())
}

fn verify_recovery(f: &Fixture, v: &Value) -> Result<(), String> {
	let rk = recovery::phrase_to_rk(s(v, "phrase")?).map_err(|e| e.to_string())?;
	if hex(rk.expose()) != s(v, "recovery_key_hex")?
		|| recovery::recovery_key_id(&rk) != s(v, "recovery_key_id")?
	{
		return Err("recovery key or id differs".into());
	}
	for b in v["blobs"].as_array().ok_or("blobs")? {
		let blob: crate::model::RecoveryBlob =
			serde_json::from_value(b["record"].clone()).map_err(|e| e.to_string())?;
		let ring = recovery::open_recovery(&rk, &f.drive, &blob).map_err(|e| e.to_string())?;
		if blob.incarnation == Incarnation(1) && ring != f.ring {
			return Err("recovered keyring differs".into());
		}
		let mut moved = blob.clone();
		moved.incarnation = Incarnation(blob.incarnation.0 + 1);
		if recovery::open_recovery(&rk, &f.drive, &moved).is_ok() {
			return Err("blob opened under another incarnation".into());
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn generation_is_deterministic() {
		assert_eq!(generate(), generate());
	}

	#[test]
	fn generated_set_verifies() {
		assert_eq!(verify(&generate()), Vec::<String>::new());
	}

	#[test]
	fn verify_requires_every_file() {
		for name in generate().keys() {
			let mut files = generate();
			files.remove(name);
			let failures = verify(&files);
			assert!(
				failures.iter().any(|f| f.starts_with(name.as_str())),
				"{name} can be omitted"
			);
		}
	}

	#[test]
	fn verify_catches_changed_values_in_every_family() {
		let edits: [(&str, &[&str]); 7] = [
			("keys.json", &["file_key", "f_nonce_hex"]),
			("aad.json", &["root_v42"]),
			("ids.json", &["drive_ids", "valid"]),
			("chunk_list.json", &["plaintext"]),
			("drive_name.json", &["name"]),
			("chunking.json", &["fixed", "chunk_lengths"]),
			("hashes.json", &["hashes"]),
		];
		for (file, path) in edits {
			let mut files = generate();
			let mut target = files.get_mut(file).unwrap();
			for key in path {
				target = &mut target[*key];
			}
			*target = json!(["00"]);
			assert!(!verify(&files).is_empty(), "a change to {file} passes");
		}
	}

	#[test]
	fn verify_catches_a_changed_byte() {
		let mut files = generate();
		let chunks = files.get_mut("chunks.json").unwrap();
		let hex_text = chunks["chunks"][0]["object"]["object_hex"]
			.as_str()
			.unwrap()
			.to_owned();
		let flipped = format!(
			"{}{}",
			if &hex_text[..1] == "0" { "1" } else { "0" },
			&hex_text[1..]
		);
		chunks["chunks"][0]["object"]["object_hex"] = json!(flipped);
		assert!(!verify(&files).is_empty());
	}
}
