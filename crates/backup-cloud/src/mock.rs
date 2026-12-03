//! # Mock Spacedrive Cloud
//!
//! An in-process HTTP server that answers the Cloud API's request and
//! response shapes, for tests. It holds no storage vendor, database or
//! deployment detail. Routes the backend has not built yet are marked
//! provisional in [`PROVISIONAL`]; their behavior follows the API shapes
//! the client expects and may change when the server ships.
//!
//! Beyond the routes, a test drives the parts a person or another party
//! would: approving or denying a grant in the "browser", revoking a device
//! as an admin, injecting faults, and reading back every request the client
//! sent.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use axum::{
	body::Bytes,
	extract::State,
	http::{HeaderMap, Method, StatusCode, Uri},
	response::{IntoResponse, Response},
	Router,
};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use reqwest::Url;
use serde_json::{json, Map, Value};

use sd_backup_format::{
	b64,
	entropy::{random, OsEntropy},
	ids::{DeviceId, DriveId, Incarnation, ObjectName},
	object::name_of,
};

use crate::clock::{Clock, FakeClock};
use crate::proof::{
	self, Purpose, PROOF_CLAIMS_HEADER, PROOF_HEADER, PROOF_SIGNATURE_HEADER, PROOF_SKEW,
};
use crate::recovery::RecoveryProofKey;
use crate::wire::{self, WrappedKey};

/// Route families the backend has not built yet.
pub const PROVISIONAL: &[&str] = &[
	"PUT /v1/orgs/:org/devices/:dev/keys",
	"GET /v1/orgs/:org/devices (other members' keys, include_revoked)",
	"POST /v1/orgs/:org/drives (format body)",
	"GET /v1/orgs/:org/drives/:drive",
	"keys/mine, key-requests, approve, deny, keys/devices/:dev, keys/rotate, keys/self-attach",
	"recovery",
	"heads/root, heads/device-list, objects/:name",
	"storage-credentials",
	"403 device_revoked (today 401)",
];

#[derive(Clone, Debug)]
pub struct Recorded {
	pub method: String,
	pub path: String,
	pub headers: Vec<(String, String)>,
	pub body: String,
}

/// A canned answer for the next matching requests.
#[derive(Clone, Debug)]
pub struct Fault {
	pub status: u16,
	pub code: String,
	pub retry_after: Option<u64>,
}

#[derive(Clone, Debug)]
enum GrantStatus {
	Pending,
	Approved { user: String, org: String },
	Denied,
	Used,
}

#[derive(Clone, Debug)]
struct Grant {
	device_code: String,
	user_code: String,
	name: String,
	platform: String,
	public_key: [u8; 32],
	rebind: Option<String>,
	expires_at: u64,
	interval: u64,
	last_poll: Option<u64>,
	status: GrantStatus,
}

#[derive(Clone, Debug)]
pub struct DeviceRow {
	pub id: String,
	pub org: String,
	pub user: String,
	pub name: String,
	pub platform: String,
	pub signing_public_key: [u8; 32],
	pub wrapping_public_key: Option<[u8; 32]>,
	/// The peer node id and its proof, both as sent.
	pub peer_node: Option<(String, String)>,
	pub revoked: bool,
	refresh: String,
	previous_refresh: Option<(String, u64)>,
	family_started: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingKind {
	Reserved,
	Attach,
	Recovery,
}

#[derive(Clone, Debug)]
pub struct Mapping {
	pub device: String,
	pub kind: MappingKind,
	pub detached: bool,
}

#[derive(Clone, Debug)]
struct Cred {
	audience: String,
	expires_at: u64,
	access: wire::Access,
	ttl: u64,
	epoch: u64,
	approved_until: u64,
}

impl Cred {
	fn json(&self, id: &str, token: Option<String>) -> Value {
		let mut v = json!({
			"id": id,
			"audience": self.audience,
			"expires_at": self.expires_at,
			"approved_until": self.approved_until,
			"epoch": self.epoch,
			"access": self.access,
		});
		if let Some(t) = token {
			v["token"] = json!(t);
		}
		v
	}
}

#[derive(Clone, Debug)]
struct Head {
	version: u32,
	record: Vec<u8>,
	authority_epoch: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct DriveRow {
	pub id: String,
	pub org: String,
	pub drive_id: String,
	pub incarnation: u32,
	pub name: String,
	pub key_epoch: u32,
	pub deleted: bool,
	pub creator: String,
	pub mappings: BTreeMap<String, Mapping>,
	pub wraps: BTreeMap<(String, u32), WrappedKey>,
	pub recovery: Option<wire::RecoveryBlob>,
	/// The verifier stored with the blob; the two are set and cleared
	/// together.
	recovery_proof_key: Option<RecoveryProofKey>,
	requests: Vec<wire::KeyRequest>,
	heads: BTreeMap<&'static str, Head>,
	copies: BTreeMap<String, (Vec<u8>, u32)>,
	authority_epoch: u64,
	credentials: BTreeMap<String, Cred>,
	created_at: String,
}

#[derive(Default)]
struct Inner {
	origin: String,
	users: BTreeMap<String, (String, String)>,
	members: BTreeMap<(String, String), String>,
	org_names: BTreeMap<String, String>,
	grants: Vec<Grant>,
	devices: BTreeMap<String, DeviceRow>,
	access: BTreeMap<String, (String, u64)>,
	drives: BTreeMap<String, DriveRow>,
	max_incarnation: BTreeMap<(String, String), u32>,
	jtis: BTreeSet<String>,
	faults: Vec<(String, Fault, u32)>,
	lost: Vec<(String, u32)>,
	log: Vec<Recorded>,
}

/// A running mock. Dropping it stops the server.
pub struct MockCloud {
	pub origin: Url,
	inner: Arc<Mutex<Inner>>,
	clock: Arc<FakeClock>,
	task: tokio::task::JoinHandle<()>,
}

impl Drop for MockCloud {
	fn drop(&mut self) {
		self.task.abort();
	}
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn new_id(prefix: &str) -> String {
	let bytes: [u8; 26] = random(&mut OsEntropy);
	let mut s = format!("{prefix}_");
	for (i, b) in bytes.iter().enumerate() {
		let c = if i == 0 { b % 8 } else { b % 32 };
		s.push(CROCKFORD[c as usize] as char);
	}
	s
}

fn token() -> String {
	b64::encode(&random::<32>(&mut OsEntropy))
}

fn timestamp(secs: u64) -> String {
	format!("1970-01-01T00:00:00.000Z+{secs}")
}

fn err(status: u16, code: &str) -> Response {
	err_with(status, code, Map::new())
}

fn err_with(status: u16, code: &str, extra: Map<String, Value>) -> Response {
	let mut e = Map::new();
	e.insert("code".into(), json!(code));
	e.insert("message".into(), json!(format!("mock: {code}")));
	e.extend(extra);
	(
		StatusCode::from_u16(status).expect("status"),
		axum::Json(json!({ "error": Value::Object(e) })),
	)
		.into_response()
}

fn ok(status: u16, body: Value) -> Response {
	(
		StatusCode::from_u16(status).expect("status"),
		axum::Json(body),
	)
		.into_response()
}

fn recovery_missing() -> Response {
	let mut extra = Map::new();
	extra.insert("cause".into(), json!("recovery_missing"));
	err_with(409, "conflict", extra)
}

fn no_content() -> Response {
	StatusCode::NO_CONTENT.into_response()
}

fn fid_ok(fid: &str) -> bool {
	!fid.is_empty()
		&& fid.len() <= 64
		&& fid
			.bytes()
			.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

impl MockCloud {
	pub async fn start(clock: Arc<FakeClock>) -> MockCloud {
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
			.await
			.expect("bind mock");
		let addr = listener.local_addr().expect("addr");
		let origin: Url = format!("http://{addr}").parse().expect("origin");
		let inner = Arc::new(Mutex::new(Inner {
			origin: origin.as_str().trim_end_matches('/').to_string(),
			..Inner::default()
		}));
		let app = Router::new()
			.fallback(handle)
			.with_state((inner.clone(), clock.clone()));
		let task = tokio::spawn(async move {
			let _ = axum::serve(listener, app).await;
		});
		MockCloud {
			origin,
			inner,
			clock,
			task,
		}
	}

	pub fn clock(&self) -> &Arc<FakeClock> {
		&self.clock
	}

	pub fn add_user(&self, email: &str, name: &str) -> String {
		let id = new_id("usr");
		self.inner
			.lock()
			.unwrap()
			.users
			.insert(id.clone(), (email.into(), name.into()));
		id
	}

	pub fn add_org(&self, name: &str) -> String {
		let id = new_id("org");
		self.inner
			.lock()
			.unwrap()
			.org_names
			.insert(id.clone(), name.into());
		id
	}

	pub fn add_member(&self, org: &str, user: &str, role: &str) {
		self.inner
			.lock()
			.unwrap()
			.members
			.insert((org.into(), user.into()), role.into());
	}

	/// What the user does on the approval page.
	pub fn approve_grant(&self, user_code: &str, user: &str, org: &str) {
		let mut m = self.inner.lock().unwrap();
		let g = m
			.grants
			.iter_mut()
			.find(|g| g.user_code == user_code)
			.expect("grant");
		g.status = GrantStatus::Approved {
			user: user.into(),
			org: org.into(),
		};
	}

	pub fn deny_grant(&self, user_code: &str) {
		let mut m = self.inner.lock().unwrap();
		if let Some(g) = m.grants.iter_mut().find(|g| g.user_code == user_code) {
			g.status = GrantStatus::Denied;
		}
	}

	/// An owner or admin revokes a device, for example from the dashboard.
	pub fn revoke_device(&self, device: &str) {
		let mut m = self.inner.lock().unwrap();
		revoke(&mut m, device);
	}

	pub fn device(&self, id: &str) -> Option<DeviceRow> {
		self.inner.lock().unwrap().devices.get(id).cloned()
	}

	pub fn devices(&self) -> Vec<DeviceRow> {
		self.inner
			.lock()
			.unwrap()
			.devices
			.values()
			.cloned()
			.collect()
	}

	pub fn drive(&self, format_id: &str) -> Option<DriveRow> {
		self.inner
			.lock()
			.unwrap()
			.drives
			.values()
			.find(|d| d.drive_id == format_id && !d.deleted)
			.cloned()
	}

	/// Deletes a drive the way an admin would.
	pub fn delete_drive(&self, format_id: &str) {
		let mut m = self.inner.lock().unwrap();
		for d in m.drives.values_mut() {
			if d.drive_id == format_id {
				d.deleted = true;
			}
		}
	}

	pub fn set_recovery(&self, format_id: &str, blob: wire::RecoveryBlob) {
		let mut m = self.inner.lock().unwrap();
		for d in m.drives.values_mut() {
			if d.drive_id == format_id && !d.deleted {
				d.recovery = Some(blob.clone());
			}
		}
	}

	/// The next `times` requests whose method and path contain `pattern`
	/// (as "METHOD /path") get `fault`.
	pub fn inject(&self, pattern: &str, fault: Fault, times: u32) {
		self.inner
			.lock()
			.unwrap()
			.faults
			.push((pattern.into(), fault, times));
	}

	/// Applies the next `times` matching requests, then answers 503 as if
	/// the response was lost on the way back.
	pub fn lose_response(&self, pattern: &str, times: u32) {
		self.inner
			.lock()
			.unwrap()
			.lost
			.push((pattern.into(), times));
	}

	pub fn requests(&self) -> Vec<Recorded> {
		self.inner.lock().unwrap().log.clone()
	}

	pub fn clear_requests(&self) {
		self.inner.lock().unwrap().log.clear();
	}

	pub fn user_code(&self) -> Option<String> {
		self.inner
			.lock()
			.unwrap()
			.grants
			.last()
			.map(|g| g.user_code.clone())
	}
}

fn revoke(m: &mut Inner, device: &str) {
	let Some(d) = m.devices.get_mut(device) else {
		return;
	};
	d.revoked = true;
	let org = d.org.clone();
	for drive in m.drives.values_mut().filter(|dr| dr.org == org) {
		let fids: Vec<String> = drive
			.mappings
			.iter()
			.filter(|(_, mp)| mp.device == device)
			.map(|(f, _)| f.clone())
			.collect();
		drive.wraps.retain(|(f, _), _| !fids.contains(f));
	}
}

type Shared = (Arc<Mutex<Inner>>, Arc<FakeClock>);

async fn handle(
	State((inner, clock)): State<Shared>,
	method: Method,
	uri: Uri,
	headers: HeaderMap,
	body: Bytes,
) -> Response {
	let path = uri
		.path_and_query()
		.map(|p| p.as_str().to_string())
		.unwrap_or_default();
	let mut m = inner.lock().unwrap();
	m.log.push(Recorded {
		method: method.to_string(),
		path: path.clone(),
		headers: headers
			.iter()
			.map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
			.collect(),
		body: String::from_utf8_lossy(&body).to_string(),
	});
	let key = format!("{method} {path}");
	if let Some(i) = m
		.faults
		.iter()
		.position(|(p, _, n)| *n > 0 && key.contains(p.as_str()))
	{
		let fault = m.faults[i].1.clone();
		m.faults[i].2 -= 1;
		let mut resp = err(fault.status, &fault.code);
		if let Some(secs) = fault.retry_after {
			resp.headers_mut()
				.insert("retry-after", secs.to_string().parse().expect("header"));
		}
		return resp;
	}
	if headers.contains_key("origin") {
		return err(403, "forbidden");
	}
	let now = clock.now();
	let ctx = Ctx {
		now,
		method: method.clone(),
		path: path.clone(),
		headers,
		body,
	};
	let resp = route(&mut m, &ctx);
	if let Some(i) = m
		.lost
		.iter()
		.position(|(p, n)| *n > 0 && key.contains(p.as_str()))
	{
		m.lost[i].1 -= 1;
		return err(503, "unavailable");
	}
	resp
}

struct Ctx {
	now: u64,
	method: Method,
	path: String,
	headers: HeaderMap,
	body: Bytes,
}

impl Ctx {
	fn json(&self) -> Option<Value> {
		serde_json::from_slice(&self.body).ok()
	}

	fn segments(&self) -> Vec<&str> {
		self.path
			.split('?')
			.next()
			.unwrap_or("")
			.trim_start_matches('/')
			.split('/')
			.collect()
	}

	fn query(&self, name: &str) -> Option<&str> {
		self.path.split_once('?').and_then(|(_, q)| {
			q.split('&').find_map(|kv| {
				kv.split_once('=')
					.filter(|(k, _)| *k == name)
					.map(|(_, v)| v)
			})
		})
	}

	fn bearer(&self) -> Option<&str> {
		self.headers
			.get("authorization")
			.and_then(|v| v.to_str().ok())
			.and_then(|v| v.strip_prefix("Bearer "))
	}
}

/// Checks a device proof against `key` for this request.
fn check_proof(m: &mut Inner, ctx: &Ctx, key: &[u8; 32], purpose: Purpose) -> bool {
	let header = |name: &str| {
		ctx.headers
			.get(name)
			.and_then(|v| v.to_str().ok())
			.map(str::to_string)
	};
	let req = ProofRequest {
		origin: &m.origin,
		method: ctx.method.as_str(),
		path: &ctx.path,
		body: &ctx.body,
		now: ctx.now,
	};
	match verify_request_proof(&req, &header, key, purpose) {
		Some(claims) => m.jtis.insert(claims.jti),
		None => false,
	}
}

/// One request as the mock's proof check sees it.
pub struct ProofRequest<'a> {
	pub origin: &'a str,
	pub method: &'a str,
	pub path: &'a str,
	pub body: &'a [u8],
	pub now: u64,
}

/// The mock's proof check without the single-use rule, so tests can run it
/// on fixed values.
pub fn verify_request_proof(
	req: &ProofRequest<'_>,
	header: &dyn Fn(&str) -> Option<String>,
	key: &[u8; 32],
	purpose: Purpose,
) -> Option<proof::Claims> {
	let vk = VerifyingKey::from_bytes(key).ok()?;
	// Each purpose has exactly one accepted header form.
	let claims = if purpose.binds_body() {
		if header(PROOF_HEADER).is_some() {
			return None;
		}
		proof::verify_parts(
			&header(PROOF_CLAIMS_HEADER)?,
			&header(PROOF_SIGNATURE_HEADER)?,
			&vk,
		)?
	} else {
		if header(PROOF_CLAIMS_HEADER).is_some() || header(PROOF_SIGNATURE_HEADER).is_some() {
			return None;
		}
		proof::verify(&header(PROOF_HEADER)?, &vk)?
	};
	let aud = format!("{}{}", req.origin, req.path);
	let fresh = claims.iat + PROOF_SKEW >= req.now && claims.iat <= req.now + PROOF_SKEW;
	let bound = !purpose.binds_body()
		|| (claims.method.as_deref() == Some(req.method)
			&& claims.body_sha256.as_deref() == Some(proof::body_hash(req.body).as_str()));
	(claims.domain == proof::PROOF_DOMAIN
		&& claims.aud == aud
		&& claims.purpose == purpose
		&& fresh
		&& bound)
		.then_some(claims)
}

/// The mock's check of a signature over the registration bytes.
pub fn verify_register(
	org: &str,
	user: &str,
	wrap: &[u8; 32],
	signing: &[u8; 32],
	sig: &[u8; 64],
) -> bool {
	let (Some(msg), Ok(vk)) = (
		proof::register_message(org, user, wrap),
		VerifyingKey::from_bytes(signing),
	) else {
		return false;
	};
	vk.verify(&msg, &Signature::from_bytes(sig)).is_ok()
}

/// The mock's check of a signature over the peer-node bytes.
pub fn verify_peer_node(org: &str, signing: &[u8; 32], node: &str, sig: &[u8; 64]) -> bool {
	let (Some(msg), Ok(vk)) = (
		proof::peer_node_message(org, signing, node),
		VerifyingKey::from_bytes(signing),
	) else {
		return false;
	};
	vk.verify(&msg, &Signature::from_bytes(sig)).is_ok()
}

fn route(m: &mut Inner, ctx: &Ctx) -> Response {
	let seg = ctx.segments();
	let method = ctx.method.clone();
	match (method.as_str(), seg.as_slice()) {
		("POST", ["v1", "oauth", "device_authorization"]) => device_authorization(m, ctx),
		("POST", ["v1", "oauth", "token"]) => token_exchange(m, ctx),
		("POST", ["v1", "orgs", org, "devices", "refresh"]) => refresh(m, ctx, org),
		_ => {
			let device = match authenticate(m, ctx) {
				Ok(d) => d,
				Err(r) => return r,
			};
			authed(m, ctx, &device, &seg)
		}
	}
}

fn device_authorization(m: &mut Inner, ctx: &Ctx) -> Response {
	let Some(body) = ctx.json() else {
		return err(400, "bad_request");
	};
	let Some(key) = body["public_key"]
		.as_str()
		.and_then(|k| b64::decode_array::<32>(k).ok())
	else {
		return err(422, "validation_failed");
	};
	let rebind = match body["device_id"].as_str() {
		None => None,
		Some(id) => {
			let Some(dev) = m.devices.get(id).cloned() else {
				return err(403, "forbidden");
			};
			if dev.revoked
				|| dev.signing_public_key != key
				|| !check_proof(m, ctx, &dev.signing_public_key, Purpose::Rebind)
			{
				return err(403, "forbidden");
			}
			Some(dev.id)
		}
	};
	let user_code: String = random::<10>(&mut OsEntropy)
		.iter()
		.map(|b| CROCKFORD[(b % 32) as usize] as char)
		.collect();
	let g = Grant {
		device_code: token(),
		user_code: user_code.clone(),
		name: body["name"].as_str().unwrap_or("").into(),
		platform: body["platform"].as_str().unwrap_or("").into(),
		public_key: key,
		rebind,
		expires_at: ctx.now + 600,
		interval: 5,
		last_poll: None,
		status: GrantStatus::Pending,
	};
	let resp = json!({
		"device_code": g.device_code,
		"user_code": user_code,
		"verification_uri": format!("{}/device", m.origin),
		"expires_in": 600,
		"interval": 5,
	});
	m.grants.push(g);
	ok(200, resp)
}

fn token_exchange(m: &mut Inner, ctx: &Ctx) -> Response {
	let Some(body) = ctx.json() else {
		return err(400, "bad_request");
	};
	let code = body["device_code"].as_str().unwrap_or("").to_string();
	let Some(i) = m.grants.iter().position(|g| g.device_code == code) else {
		return err(400, "invalid_grant");
	};
	let now = ctx.now;
	{
		let g = &mut m.grants[i];
		if now >= g.expires_at {
			return err(400, "expired_token");
		}
		if let Some(last) = g.last_poll {
			if now < last + g.interval {
				g.interval += 5;
				g.last_poll = Some(now);
				return (
					StatusCode::BAD_REQUEST,
					axum::Json(json!({"error": "slow_down"})),
				)
					.into_response();
			}
		}
		g.last_poll = Some(now);
	}
	let g = m.grants[i].clone();
	let (user, org) = match g.status {
		GrantStatus::Pending => return err(400, "authorization_pending"),
		GrantStatus::Denied => return err(400, "access_denied"),
		GrantStatus::Used => return err(400, "invalid_grant"),
		GrantStatus::Approved { user, org } => (user, org),
	};
	if !check_proof(m, ctx, &g.public_key, Purpose::GrantExchange) {
		return err(400, "invalid_grant");
	}
	m.grants[i].status = GrantStatus::Used;
	let refresh = token();
	if let Some(id) = &g.rebind {
		// A rebind starts a new token family on the existing record.
		let Some(d) = m
			.devices
			.get_mut(id)
			.filter(|d| !d.revoked && d.org == org && d.user == user)
		else {
			return err(400, "invalid_grant");
		};
		d.refresh = refresh.clone();
		d.previous_refresh = None;
		d.family_started = now;
		let access = token();
		m.access.insert(access.clone(), (id.clone(), now + 300));
		return ok(
			200,
			json!({
				"access_token": access,
				"refresh_token": refresh,
				"expires_in": 300,
				"device_id": id,
				"organization_id": org,
			}),
		);
	}
	let id = new_id("dev");
	m.devices.insert(
		id.clone(),
		DeviceRow {
			id: id.clone(),
			org: org.clone(),
			user,
			name: g.name,
			platform: g.platform,
			signing_public_key: g.public_key,
			wrapping_public_key: None,
			peer_node: None,
			revoked: false,
			refresh: refresh.clone(),
			previous_refresh: None,
			family_started: now,
		},
	);
	let access = token();
	m.access.insert(access.clone(), (id.clone(), now + 300));
	ok(
		200,
		json!({
			"access_token": access,
			"refresh_token": refresh,
			"expires_in": 300,
			"device_id": id,
			"organization_id": org,
		}),
	)
}

fn refresh(m: &mut Inner, ctx: &Ctx, org: &str) -> Response {
	let Some(body) = ctx.json() else {
		return err(400, "bad_request");
	};
	let presented = body["refresh_token"].as_str().unwrap_or("").to_string();
	let now = ctx.now;
	let Some(dev) = m
		.devices
		.values()
		.find(|d| {
			d.org == org
				&& (d.refresh == presented
					|| d.previous_refresh.as_ref().map(|(t, _)| t) == Some(&presented))
		})
		.cloned()
	else {
		return err(400, "invalid_grant");
	};
	if dev.revoked || now > dev.family_started + 30 * 24 * 3600 {
		return err(400, "invalid_grant");
	}
	if !check_proof(m, ctx, &dev.signing_public_key, Purpose::Refresh) {
		return err(400, "invalid_grant");
	}
	if dev.refresh != presented {
		let within_grace = dev
			.previous_refresh
			.as_ref()
			.is_some_and(|(_, at)| now <= at + 10);
		if !within_grace {
			revoke(m, &dev.id);
			return err(400, "invalid_grant");
		}
	}
	let next = token();
	let d = m.devices.get_mut(&dev.id).expect("device");
	d.previous_refresh = Some((presented, now));
	d.refresh = next.clone();
	let access = token();
	m.access.insert(access.clone(), (dev.id.clone(), now + 300));
	ok(
		200,
		json!({"access_token": access, "refresh_token": next, "expires_in": 300}),
	)
}

#[allow(clippy::result_large_err)]
fn authenticate(m: &mut Inner, ctx: &Ctx) -> Result<DeviceRow, Response> {
	let Some(token) = ctx.bearer() else {
		return Err(err(401, "unauthorized"));
	};
	let Some((dev, exp)) = m.access.get(token).cloned() else {
		return Err(err(401, "unauthorized"));
	};
	let d = m
		.devices
		.get(&dev)
		.cloned()
		.ok_or_else(|| err(401, "unauthorized"))?;
	// A revoked device is told apart from an expired token on every route.
	if d.revoked {
		return Err(err(403, "device_revoked"));
	}
	if ctx.now >= exp {
		return Err(err(401, "unauthorized"));
	}
	Ok(d)
}

fn role(m: &Inner, org: &str, user: &str) -> Option<String> {
	m.members.get(&(org.to_string(), user.to_string())).cloned()
}

fn device_json(d: &DeviceRow) -> Value {
	let fp = d
		.wrapping_public_key
		.map(|w| crate::fingerprint::CloudFingerprint::of(&d.signing_public_key, &w).to_string());
	json!({
		"id": d.id,
		"user_id": d.user,
		"name": d.name,
		"platform": d.platform,
		"signing_public_key": b64::encode(&d.signing_public_key),
		"wrapping_public_key": d.wrapping_public_key.map(|w| b64::encode(&w)),
		"fingerprint": fp,
		"peer_node_id": d.peer_node.as_ref().map(|p| &p.0),
		"peer_node_proof": d.peer_node.as_ref().map(|p| &p.1),
		"created_at": timestamp(d.family_started),
		"revoked_at": d.revoked.then(|| timestamp(0)),
	})
}

fn drive_json(d: &DriveRow, caller: &DeviceRow) -> Value {
	let attached = d
		.wraps
		.keys()
		.any(|(f, _)| d.mappings.get(f).is_some_and(|mp| mp.device == caller.id));
	json!({
		"id": d.id,
		"drive_id": d.drive_id,
		"incarnation": d.incarnation,
		"name": d.name,
		"key_epoch": d.key_epoch,
		"attached": attached,
		"created_at": d.created_at,
	})
}

fn commit_eligible(m: &Inner, d: &DriveRow, device: &DeviceRow) -> bool {
	!device.revoked
		&& m.devices.get(&device.id).is_some_and(|r| !r.revoked)
		&& d.mappings
			.values()
			.any(|mp| mp.device == device.id && mp.kind == MappingKind::Attach && !mp.detached)
}

fn authed(m: &mut Inner, ctx: &Ctx, me: &DeviceRow, seg: &[&str]) -> Response {
	let method = ctx.method.as_str();
	if let ["v1", "me"] = seg {
		let (email, name) = m.users.get(&me.user).cloned().unwrap_or_default();
		let memberships: Vec<Value> = m
			.members
			.iter()
			.filter(|((_, u), _)| u == &me.user)
			.map(|((o, _), r)| {
				json!({
					"organizationId": o,
					"organizationName": m.org_names.get(o).cloned().unwrap_or_default(),
					"memberId": format!("mem_{}", &o[4..]),
					"role": r,
				})
			})
			.collect();
		return ok(
			200,
			json!({
				"user": {"id": me.user, "email": email, "name": name},
				"activeOrganizationId": me.org,
				"memberships": memberships,
			}),
		);
	}
	let ["v1", "orgs", org, rest @ ..] = seg else {
		return err(404, "not_found");
	};
	let org = *org;
	if me.org != org {
		return err(403, "forbidden");
	}
	let Some(my_role) = role(m, org, &me.user) else {
		return err(403, "forbidden");
	};
	if my_role == "billing" {
		return err(403, "forbidden");
	}
	let admin = my_role == "owner" || my_role == "admin";
	match (method, rest) {
		("GET", ["devices"]) => {
			let include = ctx.query("include_revoked") == Some("true");
			let list: Vec<Value> = m
				.devices
				.values()
				.filter(|d| d.org == org && (include || !d.revoked))
				.map(device_json)
				.collect();
			ok(200, json!({ "devices": list }))
		}
		("DELETE", ["devices", dev]) => {
			let Some(target) = m.devices.get(*dev).cloned() else {
				return err(404, "not_found");
			};
			if target.org != org || (!admin && target.user != me.user) {
				return err(403, "forbidden");
			}
			revoke(m, dev);
			no_content()
		}
		("PUT", ["devices", dev, "keys"]) => {
			if *dev != me.id {
				return err(403, "forbidden");
			}
			if !check_proof(m, ctx, &me.signing_public_key, Purpose::RegisterKeys) {
				return err(403, "forbidden");
			}
			let Some(body) = ctx.json() else {
				return err(400, "bad_request");
			};
			let Some(wrap) = body["wrapping_public_key"]
				.as_str()
				.and_then(|k| b64::decode_array::<32>(k).ok())
			else {
				return err(422, "validation_failed");
			};
			let Some(sig) = body["proof"]
				.as_str()
				.and_then(|k| b64::decode_array::<64>(k).ok())
			else {
				return err(422, "validation_failed");
			};
			if !verify_register(org, &me.user, &wrap, &me.signing_public_key, &sig) {
				return err(422, "validation_failed");
			}
			let peer = match (
				body["peer_node_id"].as_str(),
				body["peer_node_proof"].as_str(),
			) {
				(None, None) => None,
				(Some(node), Some(sig)) => {
					let Ok(sig) = b64::decode_array::<64>(sig) else {
						return err(422, "validation_failed");
					};
					if !verify_peer_node(org, &me.signing_public_key, node, &sig) {
						return err(422, "validation_failed");
					}
					Some((node.to_string(), b64::encode(&sig)))
				}
				_ => return err(422, "validation_failed"),
			};
			let d = m.devices.get_mut(*dev).expect("device");
			if d.wrapping_public_key.is_some() {
				return err(409, "conflict");
			}
			d.wrapping_public_key = Some(wrap);
			d.peer_node = peer;
			no_content()
		}
		("POST", ["drives"]) => create_drive(m, ctx, me, org),
		("GET", ["drives"]) => {
			let list: Vec<Value> = m
				.drives
				.values()
				.filter(|d| d.org == org && !d.deleted)
				.map(|d| drive_json(d, me))
				.collect();
			ok(200, json!({ "drives": list }))
		}
		(_, ["drives", res, tail @ ..]) => {
			let Some(drive) = m
				.drives
				.get(*res)
				.cloned()
				.filter(|d| d.org == org && !d.deleted)
			else {
				return err(404, "drive_not_found");
			};
			drive_route(m, ctx, me, admin, drive, tail)
		}
		_ => err(404, "not_found"),
	}
}

fn create_drive(m: &mut Inner, ctx: &Ctx, me: &DeviceRow, org: &str) -> Response {
	let Some(body) = ctx.json() else {
		return err(400, "bad_request");
	};
	let Ok(req) = serde_json::from_value::<wire::FormatDriveCreate>(body) else {
		return err(422, "validation_failed");
	};
	if req.recovery.is_some() != req.recovery_proof_key.is_some() {
		return err(422, "validation_failed");
	}
	if DriveId::parse(&req.drive_id).is_err()
		|| !fid_ok(&req.format_device_id)
		|| req.name.is_empty()
		|| req.name.len() > 200
	{
		return err(422, "validation_failed");
	}
	if req.wrapped_keys.len() != 1
		|| req.wrapped_keys[0].device_id.as_str() != req.format_device_id
		|| req.wrapped_keys[0].incarnation.0 != req.incarnation
		|| req.wrapped_keys[0].epoch.0 != 1
		|| req.key_epoch != 1
	{
		return err(422, "validation_failed");
	}
	let key = (org.to_string(), req.drive_id.clone());
	let max = m.max_incarnation.get(&key).copied().unwrap_or(0);
	let live = m
		.drives
		.values()
		.any(|d| d.org == org && d.drive_id == req.drive_id && !d.deleted);
	if live || req.incarnation != max + 1 {
		let mut extra = Map::new();
		extra.insert("max_incarnation".into(), json!(max));
		if live {
			extra.insert("live".into(), json!(true));
		}
		return err_with(409, "drive_exists", extra);
	}
	m.max_incarnation.insert(key, req.incarnation);
	let id = new_id("drv");
	let mut mappings = BTreeMap::new();
	mappings.insert(
		req.format_device_id.clone(),
		Mapping {
			device: me.id.clone(),
			kind: MappingKind::Attach,
			detached: false,
		},
	);
	let mut wraps = BTreeMap::new();
	wraps.insert(
		(req.format_device_id.clone(), 1),
		req.wrapped_keys[0].clone(),
	);
	let row = DriveRow {
		id: id.clone(),
		org: org.into(),
		drive_id: req.drive_id,
		incarnation: req.incarnation,
		name: req.name,
		key_epoch: 1,
		deleted: false,
		creator: me.user.clone(),
		mappings,
		wraps,
		recovery: req.recovery,
		recovery_proof_key: req.recovery_proof_key,
		requests: Vec::new(),
		heads: BTreeMap::new(),
		copies: BTreeMap::new(),
		authority_epoch: 0,
		credentials: BTreeMap::new(),
		created_at: timestamp(ctx.now),
	};
	let resp = drive_json(&row, me);
	m.drives.insert(id, row);
	ok(201, resp)
}

fn drive_route(
	m: &mut Inner,
	ctx: &Ctx,
	me: &DeviceRow,
	admin: bool,
	mut drive: DriveRow,
	tail: &[&str],
) -> Response {
	let method = ctx.method.as_str();
	let resp = match (method, tail) {
		("GET", []) => ok(200, drive_json(&drive, me)),
		("DELETE", []) => {
			if !admin {
				return err(403, "forbidden");
			}
			drive.deleted = true;
			no_content()
		}
		("PUT", ["recovery"]) => {
			let Some(body) = ctx.json() else {
				return err(400, "bad_request");
			};
			let (Some(blob), Some(key)) = (
				serde_json::from_value::<wire::RecoveryBlob>(body["recovery"].clone()).ok(),
				serde_json::from_value::<RecoveryProofKey>(body["recovery_proof_key"].clone()).ok(),
			) else {
				return err(422, "validation_failed");
			};
			if drive.recovery.is_some() && !admin && drive.creator != me.user {
				return err(403, "forbidden");
			}
			drive.recovery = Some(blob);
			drive.recovery_proof_key = Some(key);
			no_content()
		}
		("DELETE", ["recovery"]) => {
			if !admin {
				return err(403, "forbidden");
			}
			drive.recovery = None;
			drive.recovery_proof_key = None;
			no_content()
		}
		("POST", ["keys", "rotate"]) => {
			if !commit_eligible(m, &drive, me) {
				return err(403, "forbidden");
			}
			let Some(req) = ctx
				.json()
				.and_then(|b| serde_json::from_value::<wire::KeysRotate>(b).ok())
			else {
				return err(422, "validation_failed");
			};
			if req.recovery.is_some() != req.recovery_proof_key.is_some()
				|| req.key_epoch != drive.key_epoch + 1
			{
				return err(422, "validation_failed");
			}
			if drive.recovery.is_some() && req.recovery.is_none() {
				return recovery_missing();
			}
			if req.recovery.is_some() && !admin && drive.creator != me.user {
				return err(403, "forbidden");
			}
			let attached = |f: &str| {
				drive
					.mappings
					.get(f)
					.is_some_and(|mp| mp.kind != MappingKind::Reserved && !mp.detached)
			};
			if req.wrapped_keys.iter().any(|w| {
				!attached(w.device_id.as_str())
					|| w.incarnation.0 != drive.incarnation
					|| w.epoch.0 == 0
					|| w.epoch.0 > req.key_epoch
					|| (w.epoch.0 == req.key_epoch
						&& drive
							.wraps
							.contains_key(&(w.device_id.as_str().to_string(), w.epoch.0)))
			}) {
				return err(409, "conflict");
			}
			let keep: BTreeSet<String> = req
				.wrapped_keys
				.iter()
				.map(|w| w.device_id.as_str().to_string())
				.collect();
			drive.wraps.retain(|(f, _), _| keep.contains(f));
			let mut kept = Vec::new();
			for w in req.wrapped_keys {
				let k = (w.device_id.as_str().to_string(), w.epoch.0);
				let kept_path = json!({"format_device_id": k.0, "epoch": k.1});
				if let std::collections::btree_map::Entry::Vacant(slot) = drive.wraps.entry(k) {
					slot.insert(w);
				} else {
					kept.push(kept_path);
				}
			}
			drive.key_epoch = req.key_epoch;
			if req.recovery.is_some() {
				drive.recovery = req.recovery;
				drive.recovery_proof_key = req.recovery_proof_key;
			}
			ok(200, json!({"key_epoch": drive.key_epoch, "kept": kept}))
		}
		("POST", ["keys", "self-attach"]) => {
			let Some(req) = ctx
				.json()
				.and_then(|b| serde_json::from_value::<wire::SelfAttach>(b).ok())
			else {
				return err(422, "validation_failed");
			};
			let Ok(proof) = b64::decode_array::<32>(&req.recovery_proof) else {
				return err(422, "validation_failed");
			};
			let Some(verifier) = drive.recovery_proof_key.clone() else {
				return recovery_missing();
			};
			let (Ok(fid), Ok(drive_id)) = (
				DeviceId::new(req.format_device_id.clone()),
				DriveId::parse(&drive.drive_id),
			) else {
				return err(422, "validation_failed");
			};
			if verifier.attach_proof(&drive_id, Incarnation(drive.incarnation), &fid) != proof {
				return err(403, "forbidden");
			}
			let mut epochs: Vec<u32> = req.wrapped_keys.iter().map(|w| w.epoch.0).collect();
			epochs.sort_unstable();
			if drive.mappings.contains_key(fid.as_str())
				|| epochs != (1..=drive.key_epoch).collect::<Vec<_>>()
				|| req
					.wrapped_keys
					.iter()
					.any(|w| w.device_id != fid || w.incarnation.0 != drive.incarnation)
			{
				return err(409, "conflict");
			}
			drive.mappings.insert(
				fid.as_str().to_string(),
				Mapping {
					device: me.id.clone(),
					kind: MappingKind::Recovery,
					detached: false,
				},
			);
			for w in req.wrapped_keys {
				drive.wraps.insert((fid.as_str().to_string(), w.epoch.0), w);
			}
			no_content()
		}
		("GET", ["recovery"]) => match &drive.recovery {
			Some(b) => ok(200, serde_json::to_value(b).expect("blob")),
			None => err(404, "not_found"),
		},
		("GET", ["keys", "mine"]) => {
			let keys: Vec<Value> = drive
				.wraps
				.iter()
				.filter(|((f, _), _)| {
					drive
						.mappings
						.get(f)
						.is_some_and(|mp| mp.device == me.id && !mp.detached)
				})
				.map(|(_, w)| serde_json::to_value(w).expect("wrap"))
				.collect();
			if keys.is_empty() {
				return err(404, "not_found");
			}
			ok(
				200,
				json!({"incarnation": drive.incarnation, "current_epoch": drive.key_epoch, "keys": keys}),
			)
		}
		("POST", ["key-requests"]) => {
			let fid = ctx
				.json()
				.and_then(|b| b["format_device_id"].as_str().map(str::to_string))
				.unwrap_or_default();
			if !fid_ok(&fid) {
				return err(422, "validation_failed");
			}
			if let Some(mp) = drive.mappings.get(&fid) {
				if mp.device != me.id {
					return err(409, "device_id_taken");
				}
			}
			if drive
				.requests
				.iter()
				.any(|r| r.device_id == me.id && r.status == "pending")
			{
				return err(409, "conflict");
			}
			drive.mappings.insert(
				fid.clone(),
				Mapping {
					device: me.id.clone(),
					kind: MappingKind::Reserved,
					detached: false,
				},
			);
			let r = wire::KeyRequest {
				id: new_id("kreq"),
				device_id: me.id.clone(),
				format_device_id: fid,
				status: "pending".into(),
				created_at: timestamp(ctx.now),
			};
			drive.requests.push(r.clone());
			ok(201, serde_json::to_value(r).expect("request"))
		}
		("GET", ["key-requests"]) => {
			let status = ctx.query("status");
			let list: Vec<&wire::KeyRequest> = drive
				.requests
				.iter()
				.filter(|r| status.is_none_or(|s| r.status == s))
				.collect();
			ok(200, json!({ "requests": list }))
		}
		("POST", ["key-requests", id, verb]) if *verb == "approve" || *verb == "deny" => {
			if !commit_eligible(m, &drive, me) {
				return err(403, "forbidden");
			}
			let Some(i) = drive.requests.iter().position(|r| r.id == *id) else {
				return err(404, "not_found");
			};
			if drive.requests[i].status != "pending" {
				return err(409, "conflict");
			}
			if *verb == "deny" {
				drive.requests[i].status = "denied".into();
				m.drives.insert(drive.id.clone(), drive);
				return ok(200, json!({}));
			}
			let fid = drive.requests[i].format_device_id.clone();
			let Some(wraps) = ctx
				.json()
				.and_then(|b| serde_json::from_value::<wire::Approve>(b).ok())
			else {
				return err(422, "validation_failed");
			};
			let epochs: BTreeSet<u32> = wraps.wrapped_keys.iter().map(|w| w.epoch.0).collect();
			let want: BTreeSet<u32> = (1..=drive.key_epoch).collect();
			let all_for = wraps
				.wrapped_keys
				.iter()
				.all(|w| w.device_id.as_str() == fid && w.incarnation.0 == drive.incarnation);
			if epochs != want || wraps.wrapped_keys.len() != want.len() || !all_for {
				return err(409, "conflict");
			}
			if wraps
				.wrapped_keys
				.iter()
				.any(|w| drive.wraps.contains_key(&(fid.clone(), w.epoch.0)))
			{
				return err(409, "conflict");
			}
			for w in wraps.wrapped_keys {
				drive.wraps.insert((fid.clone(), w.epoch.0), w);
			}
			if let Some(mp) = drive.mappings.get_mut(&fid) {
				if mp.kind == MappingKind::Reserved {
					mp.kind = MappingKind::Attach;
				}
			}
			drive.requests[i].status = "approved".into();
			ok(200, json!({}))
		}
		("DELETE", ["keys", "devices", dev]) => {
			let Some(target) = m.devices.get(*dev).cloned() else {
				return err(404, "not_found");
			};
			if !admin && target.user != me.user {
				return err(403, "forbidden");
			}
			let fids: Vec<String> = drive
				.mappings
				.iter()
				.filter(|(_, mp)| mp.device == *dev)
				.map(|(f, _)| f.clone())
				.collect();
			drive.wraps.retain(|(f, _), _| !fids.contains(f));
			for f in fids {
				if let Some(mp) = drive.mappings.get_mut(&f) {
					mp.detached = true;
				}
			}
			no_content()
		}
		("GET", ["heads", which]) => {
			let Some(h) = drive.heads.get(head_key(which)) else {
				return err(404, "head_not_found");
			};
			ok(
				200,
				json!({"version": h.version, "incarnation": drive.incarnation, "record": b64::encode(&h.record), "authority_epoch": h.authority_epoch}),
			)
		}
		("POST", ["heads", which]) => {
			let which = head_key(which);
			if !check_proof(m, ctx, &me.signing_public_key, Purpose::HeadCommit) {
				return err(403, "forbidden");
			}
			if which == "device-list" && !commit_eligible(m, &drive, me) {
				return err(403, "forbidden");
			}
			let Some(c) = ctx
				.json()
				.and_then(|b| serde_json::from_value::<wire::HeadCommit>(b).ok())
			else {
				return err(422, "validation_failed");
			};
			if c.base_version == Some(u32::MAX) {
				return err(422, "version_overflow");
			}
			if !head_refs_valid(&c.refs) {
				return err(422, "validation_failed");
			}
			let epochs = match (which, c.expected_epoch, c.authority_epoch) {
				("root", Some(expected), Some(authority)) => {
					if authority != expected && authority != expected.saturating_add(1) {
						return err(422, "validation_failed");
					}
					if c.base_version.is_none() && authority != expected {
						return err(422, "validation_failed");
					}
					Some((expected, authority))
				}
				("device-list", None, None) => None,
				_ => return err(422, "validation_failed"),
			};
			if c.version != c.base_version.map_or(1, |b| b + 1) {
				return err(422, "version_not_base_plus_one");
			}
			let current = drive.heads.get(which).map(|h| h.version);
			if current != c.base_version {
				let mut extra = Map::new();
				extra.insert("latest_version".into(), json!(current));
				return err_with(409, "head_version_conflict", extra);
			}
			let prior = drive
				.heads
				.get(which)
				.map(|h| name_of(&h.record).to_string());
			if prior != c.prior_hash {
				return err(422, "prior_hash_mismatch");
			}
			if let (Some((expected, _)), Some(_)) = (epochs, c.base_version) {
				if u64::from(expected) != drive.authority_epoch {
					let mut extra = Map::new();
					extra.insert("current_epoch".into(), json!(drive.authority_epoch));
					return err_with(409, "authority_epoch_conflict", extra);
				}
			}
			let Ok(record) = b64::decode(&c.record) else {
				return err(422, "validation_failed");
			};
			let name = name_of(&record).to_string();
			drive.copies.insert(name, (record.clone(), c.version));
			if let Some((_, authority)) = epochs {
				drive.authority_epoch = u64::from(authority);
			}
			drive.heads.insert(
				which,
				Head {
					version: c.version,
					record,
					authority_epoch: c.authority_epoch,
				},
			);
			ok(200, json!({"version": c.version}))
		}
		("GET", ["objects", name]) => {
			if ObjectName::parse(name).is_err() {
				return err(422, "validation_failed");
			}
			match drive.copies.get(*name) {
				Some((rec, v)) => ok(
					200,
					json!({"record": b64::encode(rec), "committed_version": v}),
				),
				None => err(404, "not_found"),
			}
		}
		("POST", ["storage-credentials"]) => {
			if !check_proof(m, ctx, &me.signing_public_key, Purpose::CredentialMint) {
				return err(403, "forbidden");
			}
			let Some(req) = ctx
				.json()
				.and_then(|b| serde_json::from_value::<wire::CredentialMint>(b).ok())
			else {
				return err(422, "validation_failed");
			};
			let approval = req.approval_seconds.unwrap_or(3600);
			if req.ttl_seconds == 0 || req.ttl_seconds > 900 || !(900..=43_200).contains(&approval)
			{
				return err(422, "validation_failed");
			}
			if req.epoch != drive.authority_epoch {
				return err(409, "not_authority_holder");
			}
			let id = new_id("cred");
			let approved_until = ctx.now + approval;
			let cred = Cred {
				audience: req.audience.clone(),
				expires_at: (ctx.now + req.ttl_seconds).min(approved_until),
				access: req.access,
				ttl: req.ttl_seconds,
				epoch: req.epoch,
				approved_until,
			};
			let body = cred.json(&id, Some(token()));
			drive.credentials.insert(id, cred);
			ok(201, body)
		}
		("GET", ["storage-credentials"]) => {
			let list: Vec<Value> = drive
				.credentials
				.iter()
				.filter(|(_, c)| {
					c.expires_at > ctx.now
						|| (c.access == wire::Access::ReadWrite && ctx.now < c.approved_until)
				})
				.map(|(id, c)| c.json(id, None))
				.collect();
			ok(200, json!({ "credentials": list }))
		}
		("POST", ["storage-credentials", id, "renew"]) => {
			if !check_proof(m, ctx, &me.signing_public_key, Purpose::CredentialMint) {
				return err(403, "forbidden");
			}
			let Some(old) = drive.credentials.get(*id).cloned() else {
				return err(404, "not_found");
			};
			if old.access == wire::Access::Read {
				return err(409, "not_renewable");
			}
			if ctx.now >= old.approved_until {
				return err(401, "approval_expired");
			}
			drive.credentials.remove(*id);
			let nid = new_id("cred");
			let cred = Cred {
				expires_at: (ctx.now + old.ttl).min(old.approved_until),
				epoch: drive.authority_epoch,
				..old
			};
			let body = cred.json(&nid, Some(token()));
			drive.credentials.insert(nid, cred);
			ok(200, body)
		}
		("DELETE", ["storage-credentials"]) => {
			let aud = ctx.query("audience").unwrap_or("").to_string();
			drive.credentials.retain(|_, c| c.audience != aud);
			no_content()
		}
		("DELETE", ["storage-credentials", id]) => {
			drive.credentials.remove(*id);
			no_content()
		}
		_ => err(404, "not_found"),
	};
	if resp.status().is_success() {
		m.drives.insert(drive.id.clone(), drive);
	}
	resp
}

/// A head's declared references are object names with no repeats, within
/// the server's limit of 32,768.
fn head_refs_valid(refs: &[String]) -> bool {
	refs.len() <= 32_768
		&& refs.iter().all(|r| ObjectName::parse(r).is_ok())
		&& refs.iter().collect::<BTreeSet<_>>().len() == refs.len()
}

fn head_key(which: &str) -> &'static str {
	if which == "root" {
		"root"
	} else {
		"device-list"
	}
}
