//! Byte-range protocol between paired devices.
//!
//! The read side of the mounts design (`docs/core/design/mounts.md`): stat,
//! bounded ranged reads, source enumeration, and snapshot fetch, so a peer
//! can replicate a source's index once and then stream file bytes on demand.
//!
//! One request per bidirectional stream — QUIC streams are cheap, requests
//! carry no session state, and cancelling an in-flight read is dropping the
//! stream. Framing is `[u32 BE length][rmp_serde message]`; `Read` and
//! `FetchSnapshot` responses are followed by exactly `len` raw bytes on the
//! same stream so payloads are never re-encoded through msgpack, and the
//! `From` variants resume an artifact by sending its tail from an offset
//! behind a header that still names the whole file. `FetchTiles`
//! is the one request answered by many frames: one `Tile` per ask, each with
//! its bytes behind it, in the order the owner finishes them.

use crate::common::contain::{self, Directory, Kind, Stat};
use crate::context::CoreContext;
use crate::device::DeviceConfig;
use crate::domain::device::{parse_device_form_factor_from_string, Device};
use crate::domain::volume::{
	DiskType, FileSystem, Volume, VolumeFingerprint, VolumeState, VolumeType,
};
use crate::ops::indexing::volume_index::{is_cloud_root, SourceStatus};
use crate::service::network::device::registry::DeviceRegistry;
use crate::service::network::protocol::peer_paths::{Listed, Protected};
use crate::service::thumbs::{remote::OpenedFile, sidecars::SidecarRow};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{FuturesUnordered, StreamExt};
use iroh::EndpointId;
use same_file::Handle;
use sd_store::file::FileKind;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Longest read a single request may ask for; larger wants are pipelined by
/// the client as consecutive requests.
pub const MAX_READ_LEN: u64 = 8 * 1024 * 1024;
/// Largest snapshot artifact either side will transfer. Real artifacts run
/// tens of megabytes per million records; a length past this bound is a
/// corrupt header or a hostile peer, not an index.
pub const MAX_SNAPSHOT_LEN: u64 = 8 * 1024 * 1024 * 1024;
/// Cap on the encoded request frame — requests are tiny; anything larger is
/// malformed or hostile.
pub const MAX_REQUEST_FRAME: u32 = 64 * 1024;
/// Most sidecars one `FetchSidecars` answer carries, about 2.5 MB of WebP.
pub const MAX_SIDECAR_PAGE: u32 = 256;
/// Rows without a record held back before they are looked up in the drive's map,
/// about 10 MB of WebP.
const MAX_UNRECORDED: usize = 1024;
/// Files that fail in one look before the rest of the page waits. Each can
/// take as long as its drive's timeout.
const MAX_FAILING: usize = 16;
/// How often, and over how long, a file must fail before a page goes out
/// without it. A replica asks again about every 30 seconds.
const GIVE_UP_AFTER: (u32, Duration) = (3, Duration::from_secs(60));
/// A failure this old says nothing about the next one.
const FAILURE_FORGOTTEN: Duration = Duration::from_secs(24 * 60 * 60);
/// Most failing files remembered.
const MAX_FAILURES: usize = 16 * 1024;
/// Starts the names of filtered snapshots, beside the snapshots they are of.
const PEER_COPY: &str = "peer-";
/// Starts the names of database exports, in their sources' folders.
const EXPORT: &str = "export-";
/// Changes when what an export leaves out does, so that a replica holding an
/// earlier one fetches it again.
const EXPORT_CONTENTS: &[u8] = b"no-origin-paths";
/// What a path in Spacedrive's own folders is answered with.
const NOT_SERVED: &str = "path is not served to paired devices";
/// Why no sidecars are sent while a source cannot be read.
const SOURCE_AWAY: &str = "the source is unavailable";
/// Largest encoded tile either side will transfer. No encoding of a tile
/// outgrows its raw envelope, so a length past this is a corrupt header or a
/// hostile peer.
pub const MAX_TILE_LEN: u64 =
	crate::service::thumbs::TILE as u64 * crate::service::thumbs::TILE as u64 * 4;

pub const BYTERANGE_PROTOCOL_NAME: &str = "byterange";

#[derive(Debug, Serialize, Deserialize)]
pub enum ByteRangeRequest {
	/// Live size and mtime for a file under a registered source.
	Stat { path: PathBuf },
	/// Up to `len` bytes at `offset`; the response header carries the actual
	/// count (short at EOF or the `MAX_READ_LEN` cap).
	Read {
		path: PathBuf,
		offset: u64,
		len: u64,
	},
	/// The serving device's registered sources.
	ListSources,
	/// The serving device's current snapshot for one source, saved fresh
	/// before sending so the replica starts from live state.
	FetchSnapshot { source_id: Uuid },
	/// The serving device's own library statistics, so peers report the
	/// same fleet-wide totals it does.
	DeviceSummary,
	/// A consistent single-file export of one source's database, for sources
	/// whose replica must carry exactly the source's own records. Appended
	/// after the original variants so their wire indices hold.
	FetchDatabase { source_id: Uuid },
	/// What the serving device publishes about itself: its hardware and the
	/// volumes it has mounted.
	DeviceFacts,
	/// Thumbnail tiles for files under the serving device's sources, for a
	/// replica that lists those files but cannot read them to bake its own.
	FetchTiles { tiles: Vec<TileAsk> },
	/// One source's thumbnail sidecars written after `after`, oldest first,
	/// at most `limit` of them, for a replica keeping a copy.
	FetchSidecars {
		source_id: Uuid,
		after: u64,
		limit: u32,
	},
	/// `FetchSnapshot` resumed from `offset`: the header still names the
	/// whole artifact, and the bytes that follow are its tail from `offset`.
	/// A nonzero offset serves the file as it stands, without the pre-fetch
	/// save, so an interrupted copy can finish against the same bytes.
	FetchSnapshotFrom { source_id: Uuid, offset: u64 },
	/// `FetchDatabase` resumed from `offset`. The export is rebuilt, which
	/// yields the same bytes while the store's revision has not moved; the
	/// header's checksum tells the receiver whether its partial copy still
	/// matches.
	FetchDatabaseFrom { source_id: Uuid, offset: u64 },
}

/// One file whose tile a replica wants.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TileAsk {
	pub path: PathBuf,
	/// The tile version the asker already holds, or zero when it holds none,
	/// so an unchanged tile costs a header instead of its pixels.
	pub held: u64,
}

/// What the serving device has for one [`TileAsk`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TileAnswer {
	/// The asker's version is the current one.
	Current,
	/// A newer tile: `len` bytes of WebP follow the frame, a
	/// `content_width` by `content_height` image baked from a `source_width`
	/// by `source_height` file.
	Tile {
		version: u64,
		content_width: u32,
		content_height: u32,
		source_width: u32,
		source_height: u32,
		len: u64,
	},
	/// No tile: the path is outside every attached source, or nothing on the
	/// serving device can decode the file.
	Missing,
}

/// One device's own accounting of what it holds, computed by the same
/// statistics code its own UI reads. Peers cache this so every device
/// reports fleet-wide totals without re-deriving another machine's numbers
/// from replicas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDeviceSummary {
	pub file_count: u64,
	pub total_size: u64,
	pub unique_content_count: u64,
	pub total_capacity: u64,
	pub available_capacity: u64,
	/// Sources the device registered itself. Older builds omit it, and
	/// their sources then just do not count toward the fleet total.
	#[serde(default)]
	pub source_count: u32,
}

/// What a device publishes about itself. Only that device writes these
/// facts, so a peer keeps the latest copy it received and never merges it
/// into records of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteDeviceFacts {
	pub hardware: RemoteHardware,
	/// Volumes the device shows a person: the ones it has mounted, and the
	/// tracked ones it knows but cannot read right now, with their state.
	pub volumes: Vec<RemoteVolumeInfo>,
}

impl RemoteDeviceFacts {
	/// Describe this device from its configuration and its volume manager's
	/// live volumes. Hidden volumes stay out, as they do from the device's
	/// own volume list. An unmounted or locked volume travels only when it
	/// is tracked: a peer holding its replica needs to know the drive is
	/// away rather than that it stopped updating, while an untracked
	/// dataset nobody added is noise.
	pub fn describe(config: &DeviceConfig, volumes: &[Volume]) -> Self {
		Self {
			hardware: RemoteHardware {
				hardware_model: config.hardware_model.clone(),
				cpu_model: config.cpu_model.clone(),
				cpu_cores_physical: config.cpu_cores_physical,
				cpu_cores_logical: config.cpu_cores_logical,
				memory_total_bytes: config.memory_total_bytes,
				form_factor: config.form_factor.clone(),
				manufacturer: config.manufacturer.clone(),
			},
			volumes: volumes
				.iter()
				.filter(|volume| volume.is_user_visible && (volume.is_mounted || volume.is_tracked))
				.map(RemoteVolumeInfo::from)
				.collect(),
		}
	}
}

/// The hardware a device's own detection recorded, limited to what clients
/// read to describe a device.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoteHardware {
	pub hardware_model: Option<String>,
	pub cpu_model: Option<String>,
	pub cpu_cores_physical: Option<u32>,
	pub cpu_cores_logical: Option<u32>,
	pub memory_total_bytes: Option<i64>,
	pub form_factor: Option<String>,
	pub manufacturer: Option<String>,
}

impl RemoteHardware {
	/// Describe `device` with what its owner published, keeping any field
	/// the owner left unreported.
	pub fn apply_to(&self, device: &mut Device) {
		device.hardware_model = self.hardware_model.clone().or(device.hardware_model.take());
		device.cpu_model = self.cpu_model.clone().or(device.cpu_model.take());
		device.cpu_cores_physical = self.cpu_cores_physical.or(device.cpu_cores_physical);
		device.cpu_cores_logical = self.cpu_cores_logical.or(device.cpu_cores_logical);
		device.memory_total_bytes = self.memory_total_bytes.or(device.memory_total_bytes);
		device.form_factor = self
			.form_factor
			.as_deref()
			.map(parse_device_form_factor_from_string)
			.or(device.form_factor);
		device.manufacturer = self.manufacturer.clone().or(device.manufacturer.take());
	}
}

/// One volume as the device that mounts it sees it. `id` is the id that
/// device's sources anchor to, which is how a replica finds the drive it
/// lives on. Classifications travel as names and are parsed on receipt, so
/// one a peer's build does not know reads as unknown instead of failing the
/// whole response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteVolumeInfo {
	pub id: Uuid,
	pub fingerprint: String,
	pub name: String,
	pub display_name: Option<String>,
	pub mount_point: PathBuf,
	pub volume_type: String,
	pub disk_type: String,
	pub file_system: String,
	pub total_capacity: u64,
	pub available_space: u64,
	pub is_read_only: bool,
	pub is_tracked: bool,
	pub read_speed_mbps: Option<u64>,
	pub write_speed_mbps: Option<u64>,
	/// How the owner has the volume right now. A build that predates the
	/// field published only mounted volumes, so its facts read as mounted.
	/// Frames are positional, so this stays the last field: anything added
	/// after it needs its own default, and nothing may go before it.
	#[serde(default = "mounted")]
	pub state: VolumeState,
}

fn mounted() -> VolumeState {
	VolumeState::Mounted
}

impl From<&Volume> for RemoteVolumeInfo {
	fn from(volume: &Volume) -> Self {
		Self {
			id: volume.id,
			fingerprint: volume.fingerprint.0.clone(),
			name: volume.name.clone(),
			display_name: volume.display_name.clone(),
			mount_point: volume.mount_point.clone(),
			volume_type: volume.volume_type.to_string(),
			disk_type: volume.disk_type.to_string(),
			file_system: volume.file_system.to_string(),
			total_capacity: volume.total_capacity,
			available_space: volume.available_space,
			is_read_only: volume.is_read_only,
			is_tracked: volume.is_tracked,
			read_speed_mbps: volume.read_speed_mbps,
			write_speed_mbps: volume.write_speed_mbps,
			state: volume.state(),
		}
	}
}

impl RemoteVolumeInfo {
	/// The volume as this device lists it: owned by `owner`, mounted only
	/// while the owner is reachable and has it mounted, locked when the
	/// owner last said so, and last seen when its facts arrived.
	pub fn to_volume(&self, owner: Uuid, reachable: bool, observed_at: DateTime<Utc>) -> Volume {
		let mut volume = Volume::new(
			owner,
			VolumeFingerprint(self.fingerprint.clone()),
			self.name.clone(),
			self.mount_point.clone(),
		);
		volume.id = self.id;
		volume.display_name = self.display_name.clone();
		volume.volume_type = VolumeType::from_string(&self.volume_type);
		volume.disk_type = DiskType::from_string(&self.disk_type);
		volume.file_system = FileSystem::from_string(&self.file_system);
		volume.total_capacity = self.total_capacity;
		volume.available_space = self.available_space;
		volume.is_read_only = self.is_read_only;
		volume.is_tracked = self.is_tracked;
		volume.is_mounted = reachable && self.state.is_mounted();
		volume.locked = self.state.is_locked();
		volume.auto_track_eligible = false;
		volume.read_speed_mbps = self.read_speed_mbps;
		volume.write_speed_mbps = self.write_speed_mbps;
		volume.created_at = observed_at;
		volume.updated_at = observed_at;
		volume.last_seen_at = observed_at;
		volume
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteSourceInfo {
	pub id: Uuid,
	pub root: PathBuf,
	pub volume_uuid: Option<uuid::Uuid>,
	pub attached: bool,
	/// How the drive under the source stands on its owner, so a peer can
	/// say locked rather than guess from `attached`. Absent from an older
	/// build's answer and for a source on media the owner does not track.
	#[serde(default)]
	pub volume_state: Option<VolumeState>,
	pub entry_count: Option<u64>,
	pub total_bytes: Option<u64>,
	/// Version of the artifact a peer would receive: the snapshot's size and
	/// mtime, or for a nested source its store's revision. A replica holding
	/// the same generation is already current, so this is what lets a
	/// reconnect skip re-downloading an unchanged index. Zero means the owner
	/// has nothing it can describe yet.
	#[serde(default)]
	pub generation: u64,
	/// The owner's arena has moved since its last save, so the snapshot on
	/// disk is behind the truth. A fetch persists it first, which is why
	/// this is reported rather than saving on every listing.
	#[serde(default)]
	pub dirty: bool,
	/// The source's root sits inside its volume rather than at its mount
	/// point, so its arena snapshot would carry sibling paths that are not
	/// the source's to share. Replicate it as its own database instead.
	#[serde(default)]
	pub nested: bool,
	/// The source's thumbnail sidecar store and how far it has written, so a
	/// replica copies only what it lacks. Nil and zero while it has none.
	#[serde(default)]
	pub sidecar_store: Uuid,
	#[serde(default)]
	pub sidecar_cursor: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ByteRangeResponse {
	Stat {
		size: u64,
		modified_secs: Option<u64>,
	},
	/// Followed by exactly `len` raw bytes on the stream.
	ReadHeader {
		len: u64,
	},
	Sources(Vec<RemoteSourceInfo>),
	DeviceSummary(RemoteDeviceSummary),
	/// Followed by exactly `len` raw bytes on the stream. The identity fields
	/// describe the artifact this response opened, which is routinely newer
	/// than the listing that prompted the fetch: the owner saves live state
	/// before serving. The receiver records these, never the listing's.
	SnapshotHeader {
		len: u64,
		/// Version of the bytes being delivered, from the open file's size
		/// and mtime. Zero when the serving side predates this field.
		#[serde(default)]
		generation: u64,
		/// blake3 of the bytes being delivered, so the receiver can validate
		/// its temporary artifact before publishing it. All zero when the
		/// serving side predates this field.
		#[serde(default)]
		checksum: [u8; 32],
	},
	Error(String),
	/// Followed by exactly `len` raw bytes: one source's database export.
	/// Identity semantics match `SnapshotHeader`. Appended after `Error` so
	/// the original variants keep their wire indices.
	DatabaseHeader {
		len: u64,
		generation: u64,
		checksum: [u8; 32],
	},
	DeviceFacts(RemoteDeviceFacts),
	/// The answer to `FetchTiles` ask number `index`.
	Tile {
		index: u32,
		answer: TileAnswer,
	},
	/// Opens the answer to `FetchSidecars`: the store the rows come from and
	/// how many `Sidecar` frames follow.
	SidecarPage {
		store: Uuid,
		rows: u32,
	},
	/// One sidecar, written at `seq`, followed by `len` bytes of WebP.
	Sidecar {
		seq: u64,
		uuid: Uuid,
		version: u64,
		content_width: u32,
		content_height: u32,
		source_width: u32,
		source_height: u32,
		len: u64,
	},
}

pub async fn write_frame<W, T>(stream: &mut W, msg: &T) -> anyhow::Result<()>
where
	W: AsyncWrite + Unpin,
	T: Serialize,
{
	let payload = rmp_serde::to_vec(msg)?;
	stream.write_u32(payload.len() as u32).await?;
	stream.write_all(&payload).await?;
	Ok(())
}

pub async fn read_frame<R, T>(stream: &mut R) -> anyhow::Result<T>
where
	R: AsyncRead + Unpin,
	T: for<'de> Deserialize<'de>,
{
	let len = stream.read_u32().await?;
	if len > MAX_REQUEST_FRAME {
		anyhow::bail!("frame of {len} bytes exceeds limit");
	}
	let mut buf = vec![0u8; len as usize];
	stream.read_exact(&mut buf).await?;
	Ok(rmp_serde::from_slice(&buf)?)
}

pub struct ByteRangeProtocolHandler {
	context: Arc<CoreContext>,
	device_registry: Arc<RwLock<DeviceRegistry>>,
	failures: parking_lot::Mutex<Failures>,
	/// Held while a filtered snapshot is made, so two requests make one.
	filtering: tokio::sync::Mutex<()>,
}

/// Files whose tiles could not be checked, by source and record.
#[derive(Default)]
struct Failures(HashMap<(Uuid, Uuid), Failure>);

struct Failure {
	times: u32,
	first: Instant,
	last: Instant,
}

impl Failure {
	/// Whether the last failure still counts at `now`.
	fn recent(&self, now: Instant) -> bool {
		now.saturating_duration_since(self.last) < FAILURE_FORGOTTEN
	}
}

impl Failures {
	/// Count a failure of `file`.
	fn note(&mut self, file: (Uuid, Uuid), now: Instant) {
		if self.0.len() >= MAX_FAILURES && !self.0.contains_key(&file) {
			self.0.retain(|_, failure| failure.recent(now));
			if self.0.len() >= MAX_FAILURES {
				return;
			}
		}
		let failure = self
			.0
			.entry(file)
			.and_modify(|failure| {
				if !failure.recent(now) {
					(failure.times, failure.first) = (0, now);
				}
			})
			.or_insert(Failure {
				times: 0,
				first: now,
				last: now,
			});
		failure.times += 1;
		failure.last = now;
	}

	/// Whether `file` has failed often enough, for long enough, that it is the
	/// file rather than the moment.
	fn lasting(&self, file: (Uuid, Uuid), now: Instant) -> bool {
		let (times, span) = GIVE_UP_AFTER;
		self.0.get(&file).is_some_and(|failure| {
			failure.recent(now)
				&& failure.times >= times
				&& now.saturating_duration_since(failure.first) >= span
		})
	}
}

/// A peer's file, opened beneath its source and checked where it really is.
struct Opened {
	file: std::fs::File,
	real: PathBuf,
}

/// What [`filter_copy`](sd_store::filter::filter_copy) leaves out of a store.
struct Own(Listed);

impl sd_store::filter::LeftOut for Own {
	fn path(&self, path: &str) -> bool {
		self.0.holds_relative(path)
	}

	fn elsewhere(&self, path: &Path) -> bool {
		self.0.holds(path)
	}

	fn link(&self, folder: &str, target: &str) -> bool {
		self.0.holds_link(folder, target) || self.0.leads_outside(folder, target)
	}

	fn names_like(&self) -> &str {
		"%.sdlibrary%"
	}
}

impl ByteRangeProtocolHandler {
	pub fn new(context: Arc<CoreContext>, device_registry: Arc<RwLock<DeviceRegistry>>) -> Self {
		Self {
			context,
			device_registry,
			failures: Default::default(),
			filtering: Default::default(),
		}
	}

	/// The attached source root a peer's path names, and the path beneath it.
	/// Spacedrive's own folders inside a source are not served.
	async fn locate_path(&self, path: &Path) -> Result<(PathBuf, PathBuf), String> {
		let roots = self
			.context
			.volume_index()
			.sources()
			.into_iter()
			.filter(|s| s.attached)
			.map(|s| s.root);
		let located = locate(roots, path)?;
		if !super::peer_paths::may_open(&self.context, path).await {
			return Err(NOT_SERVED.into());
		}
		Ok(located)
	}

	/// Opens a peer's path beneath the attached source that holds it, so a
	/// symlink inside a source cannot serve a file outside every source. What
	/// was opened is checked, whatever its path leads to by then.
	async fn open_path(&self, path: &Path) -> Result<Opened, String> {
		let (root, relative) = self.locate_path(path).await?;
		let protected = Protected::of(&self.context).await;
		tokio::task::spawn_blocking(move || open_checked(&protected, &root, &relative))
			.await
			.map_err(|err| err.to_string())?
			.map_err(|err| err.to_string())
	}

	/// Describes a peer's path the way [`Self::open_path`] opens it, without
	/// opening it: opening a cloud placeholder would download it.
	async fn describe_path(&self, path: &Path) -> Result<Stat, String> {
		let (root, relative) = self.locate_path(path).await?;
		let protected = Protected::of(&self.context).await;
		tokio::task::spawn_blocking(move || {
			let (stat, real) =
				contain::locate_beneath(&root, &relative).map_err(|err| err.to_string())?;
			match protected.holds(&real) {
				true => Err(NOT_SERVED.to_string()),
				false => Ok(stat),
			}
		})
		.await
		.map_err(|err| err.to_string())?
	}

	/// The file behind one tile ask, or `None` for anything else.
	async fn open_for_tile(&self, path: &Path) -> Option<OpenedFile> {
		let (root, relative) = self.locate_path(path).await.ok()?;
		let protected = Protected::of(&self.context).await;
		tokio::task::spawn_blocking(move || tile_file(protected, root, relative))
			.await
			.ok()?
	}

	/// Answer every ask on one stream, each as soon as its tile is ready
	/// rather than in the order asked, so a slow video bake holds back only
	/// its own answer. An ask outside the attached sources is answered
	/// `Missing` like any file without a tile, so one bad path cannot fail
	/// the rest.
	async fn serve_tiles<W: AsyncWrite + Send + Unpin>(
		&self,
		asks: Vec<TileAsk>,
		send: &mut W,
	) -> anyhow::Result<()> {
		let total = asks.len();
		let mut answers: FuturesUnordered<_> = asks
			.into_iter()
			.enumerate()
			.map(|(index, ask)| {
				let thumbs = self.context.thumbs.clone();
				async move {
					let answer = match self.open_for_tile(&ask.path).await {
						Some(file) => {
							crate::service::thumbs::remote::answer(&thumbs, ask, file, index, total)
								.await
						}
						None => (TileAnswer::Missing, Vec::new()),
					};
					(index, answer)
				}
			})
			.collect();
		while let Some((index, (answer, bytes))) = answers.next().await {
			write_frame(
				send,
				&ByteRangeResponse::Tile {
					index: index as u32,
					answer,
				},
			)
			.await?;
			send.write_all(&bytes).await?;
		}
		Ok(())
	}

	/// A source and its root folder as they are now, or an error while its
	/// drive is away or the folder is missing or unreadable. A bucket has no
	/// folder here.
	async fn reach_source(&self, id: Uuid) -> anyhow::Result<(SourceStatus, Option<Handle>)> {
		let index = self.context.volume_index();
		let source = index
			.sources()
			.into_iter()
			.find(|source| source.id == id)
			.ok_or_else(|| anyhow::anyhow!("no such source"))?;
		// The recorded state can lag an unmount, which leaves an empty folder.
		let unmounted = index
			.volume_root_of(&source.root)
			.is_some_and(|drive| index.unmounted_volume_at(&drive).is_some());
		anyhow::ensure!(source.attached && !unmounted, SOURCE_AWAY);
		if is_cloud_root(&source.root) {
			return Ok((source, None));
		}
		// Through `.`, a folder that can be listed but not entered fails too.
		let root = match cfg!(unix) {
			true => source.root.join("."),
			false => source.root.clone(),
		};
		let folder = tokio::task::spawn_blocking(move || Handle::from_path(root))
			.await?
			.map_err(|_| anyhow::anyhow!(SOURCE_AWAY))?;
		Ok((source, Some(folder)))
	}

	/// The next `limit` sidecars of `source` a paired device may have, with the
	/// id of their store. A replica takes a short page for the last one and
	/// resumes after the last row it was given, so rows left out are made up
	/// for with later ones and a short page still means the end.
	///
	/// `reached` is the source's root from before the page was read. It is
	/// looked up again once every row is settled: rows of a source that left
	/// partway look like rows of deleted files, and a replica would not ask for
	/// them again.
	async fn sidecar_page(
		&self,
		source: &SourceStatus,
		reached: &Option<Handle>,
		mut after: u64,
		limit: u32,
	) -> anyhow::Result<(Uuid, Vec<SidecarRow>)> {
		let protected = Arc::new(Protected::of(&self.context).await);
		let limit = limit as usize;
		let mut first = None;
		let mut open: Vec<SidecarRow> = Vec::new();
		// Rows the store has no record of wait here, since finding them in the
		// drive's map is a scan of all of it.
		let mut unrecorded: Vec<SidecarRow> = Vec::new();
		loop {
			let (store, rows) = self
				.context
				.thumbs
				.sidecar_rows(source.id, after, MAX_SIDECAR_PAGE)
				.await?;
			anyhow::ensure!(
				*first.get_or_insert(store) == store,
				"the sidecars were replaced"
			);
			let exhausted = rows.len() < MAX_SIDECAR_PAGE as usize;
			if let Some(last) = rows.last() {
				after = last.seq;
				let (kept, unknown) = self.recorded_sidecars(&protected, source, rows).await?;
				open.extend(kept);
				unrecorded.extend(unknown);
			}
			let enough = exhausted || open.len() >= limit;
			if enough || unrecorded.len() >= MAX_UNRECORDED {
				let rows = std::mem::take(&mut unrecorded);
				open.extend(self.unrecorded_sidecars(&protected, source, rows).await?);
			}
			if exhausted || open.len() >= limit {
				// Everything read so far is settled, so the first rows of it
				// in order are the page.
				open.sort_by_key(|row| row.seq);
				open.truncate(limit);
				let (_, still) = self.reach_source(source.id).await?;
				anyhow::ensure!(still == *reached, SOURCE_AWAY);
				return Ok((store, open));
			}
		}
	}

	/// The rows a paired device may have among those the store has a record of,
	/// and the rows it has none of. A sidecar names its record, and the record
	/// gives the path.
	///
	/// Only a regular file's tile is sent. A replica shows tiles for nothing
	/// else, and a link's tile shows what the link led to when it was made.
	async fn recorded_sidecars(
		&self,
		protected: &Arc<Protected>,
		source: &SourceStatus,
		rows: Vec<SidecarRow>,
	) -> anyhow::Result<(Vec<SidecarRow>, Vec<SidecarRow>)> {
		let index = self.context.volume_index();
		// An error rather than an empty page, which a replica would take for
		// having read everything.
		let db = index
			.read_store(source.id)
			.await
			.ok_or_else(|| anyhow::anyhow!("the source's records cannot be read"))?;
		let uuids: Vec<Uuid> = rows.iter().map(|row| row.uuid).collect();
		let mut records: HashMap<Uuid, _> = sd_store::read::entries_by_uuids(db.pool(), &uuids)
			.await?
			.into_iter()
			.map(|entry| (entry.uuid, entry))
			.collect();
		let mut located = Vec::new();
		let mut unrecorded = Vec::new();
		for row in rows {
			match records.remove(&row.uuid) {
				Some(entry) if entry.kind == FileKind::File => {
					located.push((PathBuf::from(entry.relative_path), row));
				}
				Some(_) => {}
				None => unrecorded.push(row),
			}
		}

		for (path, _) in &mut located {
			*path = source.root.join(&*path);
		}
		let open = self.open_sidecars(protected, source, located).await?;
		Ok((open, unrecorded))
	}

	/// The rows a paired device may have among those the store has no record
	/// of. The drive's map can be ahead of the store, so they are looked up
	/// there. A row in neither has no path to check and is left out: its file
	/// is gone, so no replica lists it, or is not recorded yet, and then a
	/// replica asks for the tile by path when it shows the file.
	async fn unrecorded_sidecars(
		&self,
		protected: &Arc<Protected>,
		source: &SourceStatus,
		rows: Vec<SidecarRow>,
	) -> anyhow::Result<Vec<SidecarRow>> {
		if rows.is_empty() {
			return Ok(Vec::new());
		}
		let uuids: HashSet<Uuid> = rows.iter().map(|row| row.uuid).collect();
		let arena = self
			.context
			.volume_index()
			.resolve_index(&source.root)
			.read_owned()
			.await;
		let mut files = tokio::task::spawn_blocking(move || arena.files_by_uuids(&uuids)).await?;
		let located = rows
			.into_iter()
			.filter_map(|row| Some((files.remove(&row.uuid)?, row)))
			.collect();
		self.open_sidecars(protected, source, located).await
	}

	/// The rows whose tile was made from the regular file now at the path
	/// beside each, when that file is outside Spacedrive's own folders.
	async fn open_sidecars(
		&self,
		protected: &Arc<Protected>,
		source: &SourceStatus,
		located: Vec<(PathBuf, SidecarRow)>,
	) -> anyhow::Result<Vec<SidecarRow>> {
		let made_from = crate::service::thumbs::made_from;
		self.open_sidecars_at(protected, source, located, Instant::now(), made_from)
			.await
	}

	/// [`Self::open_sidecars`] at `now`, with what reads the files.
	///
	/// A file that cannot be looked up fails the page, so that a replica asks
	/// again, until it has failed for long enough while its source answers.
	/// Then the page goes out without it. A replica asks for the tile by path
	/// when it shows the file.
	async fn open_sidecars_at(
		&self,
		protected: &Arc<Protected>,
		source: &SourceStatus,
		located: Vec<(PathBuf, SidecarRow)>,
		now: Instant,
		made_from: impl Fn(&Directory, &OsStr, u64) -> std::io::Result<bool> + Send + 'static,
	) -> anyhow::Result<Vec<SidecarRow>> {
		let id = source.id;
		let lasting: HashSet<Uuid> = {
			let failures = self.failures.lock();
			located
				.iter()
				.map(|(_, row)| row.uuid)
				.filter(|uuid| failures.lasting((id, *uuid), now))
				.collect()
		};
		let (protected, root, known) = (protected.clone(), source.root.clone(), lasting.clone());
		let (open, failed, checked, answers) = tokio::task::spawn_blocking(move || {
			let (open, failed, checked) = open_rows(&protected, located, &known, made_from);
			let answers = failed.is_empty() || answers(&root);
			(open, failed, checked, answers)
		})
		.await?;

		let mut failures = self.failures.lock();
		// Whatever else failed, these were checked without an error.
		for uuid in checked {
			failures.0.remove(&(id, uuid));
		}
		if failed.is_empty() {
			return Ok(open);
		}
		anyhow::ensure!(answers, SOURCE_AWAY);
		for (uuid, _) in &failed {
			failures.note((id, *uuid), now);
		}
		match failed.iter().find(|(uuid, _)| !lasting.contains(uuid)) {
			Some((_, error)) => {
				anyhow::bail!("a file of the source cannot be checked: {}", error.kind())
			}
			None => {
				for (uuid, error) in &failed {
					tracing::warn!(source = %id, %uuid, %error, "left out a sidecar whose file keeps failing");
				}
				Ok(open)
			}
		}
	}

	/// One page of a registered source's sidecars, as its WebP is stored,
	/// without the files a paired device may not read.
	async fn serve_sidecars<W: AsyncWrite + Send + Unpin>(
		&self,
		source_id: Uuid,
		after: u64,
		limit: u32,
		send: &mut W,
	) -> anyhow::Result<()> {
		// An error leaves a replica where it is, to ask again later.
		let page = async {
			let (source, reached) = self.reach_source(source_id).await?;
			self.sidecar_page(&source, &reached, after, limit.min(MAX_SIDECAR_PAGE))
				.await
		};
		let (store, rows) = match page.await {
			Ok(page) => page,
			Err(err) => {
				return write_frame(send, &ByteRangeResponse::Error(err.to_string())).await;
			}
		};
		write_frame(
			send,
			&ByteRangeResponse::SidecarPage {
				store,
				rows: rows.len() as u32,
			},
		)
		.await?;
		for row in rows {
			let frame = row.tile.frame;
			write_frame(
				send,
				&ByteRangeResponse::Sidecar {
					seq: row.seq,
					uuid: row.uuid,
					version: row.tile.version,
					content_width: frame.content_width,
					content_height: frame.content_height,
					source_width: frame.source_width,
					source_height: frame.source_height,
					len: row.tile.webp.len() as u64,
				},
			)
			.await?;
			crate::service::mounts::replication::throttle()
				.acquire(row.tile.webp.len() as u64)
				.await;
			send.write_all(&row.tile.webp).await?;
		}
		Ok(())
	}

	/// One source's arena snapshot from `offset`. A fresh fetch saves live
	/// arena state first so the replica does not start a session stale; a
	/// resumed one must not, since a new save would change the bytes the
	/// receiver is partway through.
	async fn serve_snapshot<W: AsyncWrite + Send + Unpin>(
		&self,
		source_id: Uuid,
		offset: u64,
		send: &mut W,
	) -> anyhow::Result<()> {
		let cache = self.context.volume_index();
		let Some(source) = cache.sources().into_iter().find(|s| s.id == source_id) else {
			return write_frame(send, &ByteRangeResponse::Error("unknown source".into())).await;
		};
		if source.attached && offset == 0 {
			if let Err(err) = cache.save_snapshot(&source.root).await {
				tracing::debug!("pre-fetch snapshot save failed: {err}");
			}
		}
		let Some(snapshot_path) = cache.source_snapshot_path(source_id) else {
			return write_frame(
				send,
				&ByteRangeResponse::Error("source has no persistent snapshot".into()),
			)
			.await;
		};
		// Without its root there is no telling what of the drive is the
		// source's.
		if source.root.as_os_str().is_empty() {
			return write_frame(send, &ByteRangeResponse::Error(SOURCE_AWAY.into())).await;
		}
		let opened = self.peer_snapshot(snapshot_path, source_id, source.root);
		let (file, generation) = match opened.await {
			Ok(opened) => opened,
			// The error can name paths of this device.
			Err(err) => {
				tracing::warn!(source = %source_id, %err, "could not prepare a snapshot");
				return write_frame(
					send,
					&ByteRangeResponse::Error("snapshot unavailable".into()),
				)
				.await;
			}
		};
		serve_file_with_identity(send, file, Some(generation), false, offset).await
	}

	/// The snapshot at `path` as a paired device may have it for the source
	/// at `root`, with the generation of the original, which is the one a
	/// listing names.
	///
	/// A snapshot that maps the source alone and holds nothing of
	/// Spacedrive's own folders is sent as it is. Of any other a filtered
	/// copy for the source is kept beside it until the snapshot changes, so
	/// that an interrupted transfer resumes against the same bytes.
	async fn peer_snapshot(
		&self,
		path: PathBuf,
		source_id: Uuid,
		root: PathBuf,
	) -> anyhow::Result<(tokio::fs::File, u64)> {
		let _one = self.filtering.lock().await;
		let protected = Protected::of(&self.context).await;
		let (file, generation) =
			tokio::task::spawn_blocking(move || open_filtered(&protected, &path, source_id, &root))
				.await??;
		Ok((tokio::fs::File::from_std(file), generation))
	}

	/// A consistent export of one source's database from `offset`.
	async fn serve_database<W: AsyncWrite + Send + Unpin>(
		&self,
		source_id: Uuid,
		offset: u64,
		send: &mut W,
	) -> anyhow::Result<()> {
		let cache = self.context.volume_index();
		let Some(source) = cache.sources().into_iter().find(|s| s.id == source_id) else {
			return write_frame(send, &ByteRangeResponse::Error("unknown source".into())).await;
		};
		// Without its root the export cannot be checked.
		if source.root.as_os_str().is_empty() {
			return write_frame(send, &ByteRangeResponse::Error(SOURCE_AWAY.into())).await;
		}
		let Some(db) = cache.read_store(source_id).await else {
			return write_frame(
				send,
				&ByteRangeResponse::Error("source has no readable store".into()),
			)
			.await;
		};
		let Some(dirs) = cache.source_dirs() else {
			return write_frame(
				send,
				&ByteRangeResponse::Error("no persistent source layout".into()),
			)
			.await;
		};
		let source_dir = dirs.source_dir(source_id);
		sweep_exports(&source_dir);

		// The generation names the store revision this export starts
		// from, read before the export runs: a write landing mid-export
		// moves the next listing instead of mislabeling this delivery
		// as current.
		let generation = match db.revision().await {
			Ok(revision) => export_generation(revision),
			Err(err) => {
				tracing::warn!(source = %source_id, %err, "store revision unreadable");
				return write_frame(
					send,
					&ByteRangeResponse::Error("store revision unreadable".into()),
				)
				.await;
			}
		};

		// A task of its own: a request that is dropped would leave behind a
		// file that is still being written, and not yet filtered. The task
		// ends either way, and what no one takes from it is removed.
		let context = self.context.clone();
		let exported = tokio::spawn(export_database(context, db, source_dir, source.root));
		let export = match exported.await.map_err(anyhow::Error::from) {
			Ok(Ok(export)) => export,
			// The error or panic can name paths of this device.
			Ok(Err(err)) | Err(err) => {
				tracing::warn!(source = %source_id, %err, "could not export a source");
				return write_frame(send, &ByteRangeResponse::Error("export failed".into())).await;
			}
		};

		match tokio::fs::File::open(&export.0).await {
			Ok(file) => serve_file_with_identity(send, file, Some(generation), true, offset).await,
			Err(err) => {
				tracing::warn!(source = %source_id, %err, "export unavailable");
				write_frame(send, &ByteRangeResponse::Error("export unavailable".into())).await
			}
		}
	}

	async fn respond<W: AsyncWrite + Send + Unpin>(
		&self,
		request: ByteRangeRequest,
		send: &mut W,
	) -> anyhow::Result<()> {
		match request {
			ByteRangeRequest::Stat { path } => {
				let answer = match self.describe_path(&path).await {
					Ok(meta) => ByteRangeResponse::Stat {
						size: meta.len,
						modified_secs: meta.modified.and_then(|m| {
							m.duration_since(std::time::UNIX_EPOCH)
								.ok()
								.map(|d| d.as_secs())
						}),
					},
					Err(reason) => ByteRangeResponse::Error(reason),
				};
				write_frame(send, &answer).await
			}
			ByteRangeRequest::Read { path, offset, len } => {
				let mut file = match self.open_path(&path).await {
					Ok(opened) => tokio::fs::File::from_std(opened.file),
					Err(reason) => {
						return write_frame(send, &ByteRangeResponse::Error(reason)).await;
					}
				};
				let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);
				let available = size.saturating_sub(offset);
				let take = len.min(MAX_READ_LEN).min(available);

				use tokio::io::AsyncSeekExt;
				if offset > 0 {
					file.seek(std::io::SeekFrom::Start(offset)).await?;
				}
				write_frame(send, &ByteRangeResponse::ReadHeader { len: take }).await?;

				let mut remaining = take;
				let mut buf = vec![0u8; 256 * 1024];
				while remaining > 0 {
					let want = remaining.min(buf.len() as u64) as usize;
					let n = file.read(&mut buf[..want]).await?;
					if n == 0 {
						// The file shrank mid-read; the client sees a short
						// stream and treats it as a failed request.
						break;
					}
					send.write_all(&buf[..n]).await?;
					remaining -= n as u64;
				}
				Ok(())
			}
			ByteRangeRequest::FetchTiles { tiles } => self.serve_tiles(tiles, send).await,
			ByteRangeRequest::FetchSidecars {
				source_id,
				after,
				limit,
			} => self.serve_sidecars(source_id, after, limit, send).await,
			ByteRangeRequest::ListSources => {
				let cache = self.context.volume_index();
				let mut sources = Vec::new();
				for s in cache.sources() {
					// A source at its volume's mount point travels as the
					// volume's arena snapshot; one nested inside travels as
					// its own database, whose generation is its store's
					// revision rather than any snapshot's.
					let nested = cache
						.volume_root_of(&s.root)
						.is_some_and(|volume_root| volume_root != s.root);
					let generation = if nested {
						store_generation(cache, s.id).await
					} else {
						cache
							.source_snapshot_path(s.id)
							.and_then(|path| std::fs::metadata(path).ok())
							.and_then(|meta| {
								Some(crate::infra::source_version::source_version(
									meta.len(),
									meta.modified().ok()?,
								))
							})
							.unwrap_or(0)
					};
					// Only an attached source can have live changes; a
					// detached one is already only its snapshot. A database
					// generation already moves with every committed write.
					let dirty = if s.attached && !nested {
						cache.resolve_index(&s.root).read().await.is_dirty()
					} else {
						false
					};
					// A nested source's recorded totals are the drive's
					// until its store holds something.
					let (entry_count, total_bytes) = match nested {
						true => store_totals(cache, s.id).await,
						false => (s.entry_count, s.total_bytes),
					};
					let (sidecar_store, sidecar_cursor) =
						self.context.thumbs.sidecar_mark(s.id).await;
					sources.push(RemoteSourceInfo {
						id: s.id,
						root: s.root,
						volume_uuid: s.volume_uuid,
						attached: s.attached,
						volume_state: s.volume_state,
						entry_count,
						total_bytes,
						generation,
						dirty,
						nested,
						sidecar_store,
						sidecar_cursor,
					});
				}
				write_frame(send, &ByteRangeResponse::Sources(sources)).await
			}
			ByteRangeRequest::DeviceSummary => {
				let libraries = self.context.libraries().await.get_open_libraries().await;
				let Some(library) = libraries.first() else {
					return write_frame(send, &ByteRangeResponse::Error("no open library".into()))
						.await;
				};
				let db = library.db().conn();
				let (file_count, total_size) =
					crate::library::Library::calculate_file_statistics_static(db)
						.await
						.unwrap_or((0, 0));
				let unique_content_count =
					crate::library::Library::calculate_unique_content_count_static(db)
						.await
						.unwrap_or(0);
				let source_count = crate::library::Library::calculate_source_count_static(db)
					.await
					.unwrap_or(0);
				let live = crate::library::Library::live_capacity_by_fingerprint(
					&self.context.volume_manager,
				)
				.await;
				let (total_capacity, available_capacity) =
					crate::library::Library::calculate_volume_capacity_static(db, &live)
						.await
						.unwrap_or((0, 0));
				write_frame(
					send,
					&ByteRangeResponse::DeviceSummary(RemoteDeviceSummary {
						file_count,
						total_size,
						unique_content_count,
						total_capacity,
						available_capacity,
						source_count,
					}),
				)
				.await
			}
			ByteRangeRequest::FetchSnapshot { source_id } => {
				self.serve_snapshot(source_id, 0, send).await
			}
			ByteRangeRequest::FetchSnapshotFrom { source_id, offset } => {
				self.serve_snapshot(source_id, offset, send).await
			}
			ByteRangeRequest::FetchDatabase { source_id } => {
				self.serve_database(source_id, 0, send).await
			}
			ByteRangeRequest::FetchDatabaseFrom { source_id, offset } => {
				self.serve_database(source_id, offset, send).await
			}
			ByteRangeRequest::DeviceFacts => {
				let config = match self.context.device_manager.config() {
					Ok(config) => config,
					Err(err) => {
						return write_frame(
							send,
							&ByteRangeResponse::Error(format!("device config unavailable: {err}")),
						)
						.await;
					}
				};
				let volumes = self.context.volume_manager.get_all_volumes().await;
				write_frame(
					send,
					&ByteRangeResponse::DeviceFacts(RemoteDeviceFacts::describe(&config, &volumes)),
				)
				.await
			}
		}
	}
}

/// The longest attached source root holding `path`, and the rest of `path`
/// beneath it. Nested sources resolve to the innermost, which is the one
/// whose containment the user chose most narrowly.
fn locate(
	roots: impl IntoIterator<Item = PathBuf>,
	path: &Path,
) -> Result<(PathBuf, PathBuf), String> {
	if path.components().any(|c| matches!(c, Component::ParentDir)) {
		return Err("path traversal refused".into());
	}
	let root = roots
		.into_iter()
		.filter(|root| path.starts_with(root))
		.max_by_key(|root| root.components().count())
		.ok_or_else(|| "path is not under an attached registered source".to_string())?;
	let relative = path
		.strip_prefix(&root)
		.map_err(|_| "path is not under an attached registered source".to_string())?
		.components()
		.collect();
	Ok((root, relative))
}

/// The rows of `located` whose file is outside Spacedrive's own folders and is
/// the one `made_from` finds the row's tile was made from, the rows whose file
/// could not be looked up, and the rows checked without an error. It stops once
/// too many fail that are not in `known`.
fn open_rows(
	protected: &Protected,
	located: Vec<(PathBuf, SidecarRow)>,
	known: &HashSet<Uuid>,
	made_from: impl Fn(&Directory, &OsStr, u64) -> std::io::Result<bool>,
) -> (Vec<SidecarRow>, Vec<(Uuid, std::io::Error)>, Vec<Uuid>) {
	let mut open = Vec::with_capacity(located.len());
	let mut failed = Vec::new();
	let mut checked = Vec::with_capacity(located.len());
	let mut unknown = 0;
	for (path, row) in located {
		let (uuid, version) = (row.uuid, row.tile.version);
		match protected.open_file(&path, |folder, name| made_from(folder, name, version)) {
			Ok(made) => {
				checked.push(uuid);
				if made {
					open.push(row);
				}
			}
			// One closed folder must not hold up the rest of the source. A
			// replica asks for the tile by path when it shows the file. A
			// closed root fails the whole page.
			Err(error) if never_readable(&error) => {
				tracing::debug!(%uuid, %error, "left out a sidecar");
			}
			Err(error) => {
				unknown += usize::from(!known.contains(&uuid));
				failed.push((uuid, error));
				if unknown >= MAX_FAILING {
					break;
				}
			}
		}
	}
	(open, failed, checked)
}

/// Whether the folder at `root` can be listed and something in it looked up,
/// when there is anything in it. A file that fails while this holds is not the
/// whole drive failing.
fn answers(root: &Path) -> bool {
	let Ok(mut entries) = std::fs::read_dir(root) else {
		return false;
	};
	match entries.next() {
		None => true,
		first => first
			.into_iter()
			.chain(entries.take(MAX_FAILING))
			.any(|entry| entry.is_ok_and(|entry| entry.path().symlink_metadata().is_ok())),
	}
}

/// Opens `relative` beneath a source root and checks where what was opened
/// is. The root itself is the folder the user chose, so it opens directly;
/// anything below it goes through the handle-based containment check.
fn open_checked(protected: &Protected, root: &Path, relative: &Path) -> std::io::Result<Opened> {
	let file = match relative.as_os_str().is_empty() {
		true => contain::open_root(root)?,
		false => contain::open_beneath(root, relative)?,
	};
	let real = contain::real_path(&file)?;
	match protected.holds(&real) {
		true => Err(std::io::Error::new(
			std::io::ErrorKind::PermissionDenied,
			NOT_SERVED,
		)),
		false => Ok(Opened { file, real }),
	}
}

/// What a tile of `relative` beneath `root` is made from, when that is a
/// regular file a paired device may read.
///
/// Producers open files by name, so the tile is made at the file's own path
/// and dropped when, by then, the file asked for is another one.
fn tile_file(protected: Protected, root: PathBuf, relative: PathBuf) -> Option<OpenedFile> {
	let found = |protected: &Protected| {
		let Opened { file, real } = open_checked(protected, &root, &relative).ok()?;
		let stat = Stat::from(&file.metadata().ok()?);
		(stat.kind == Kind::File).then_some((real, stat))
	};
	let (real, stat) = found(&protected)?;
	// Spelled from the source's root where it can be, which producers read
	// more widely than the form Windows gives.
	let root_real = contain::open_root(&root)
		.and_then(|root| contain::real_path(&root))
		.ok()?;
	let path = match real.strip_prefix(&root_real) {
		Ok(inner) if !inner.as_os_str().is_empty() => root.join(inner),
		_ => real.clone(),
	};
	let modified = stat.modified?;
	let len = stat.len;
	let unchanged = {
		let (root, relative) = (root.clone(), relative.clone());
		move || {
			let Ok(Opened { file, real: now }) = open_checked(&protected, &root, &relative) else {
				return false;
			};
			let Ok(metadata) = file.metadata() else {
				return false;
			};
			let now_stat = Stat::from(&metadata);
			now == real
				&& now_stat.identity == stat.identity
				&& now_stat.len == stat.len
				&& now_stat.modified == stat.modified
		}
	};
	Some(OpenedFile {
		path,
		len,
		modified,
		unchanged: Box::new(unchanged),
	})
}

/// A database export on disk, removed when it is dropped.
struct Export(PathBuf);

impl Drop for Export {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
	}
}

/// The process whose exports these are, as their names carry it.
fn export_run() -> &'static str {
	static RUN: std::sync::LazyLock<String> =
		std::sync::LazyLock::new(|| Uuid::now_v7().simple().to_string());
	&RUN
}

/// Remove the exports an earlier run left in a source's folder, which may
/// hold what was never to be sent. This run's are in use, or remove
/// themselves.
pub(crate) fn sweep_exports(source_dir: &Path) {
	for entry in std::fs::read_dir(source_dir)
		.into_iter()
		.flatten()
		.flatten()
	{
		let name = entry.file_name();
		let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(EXPORT)) else {
			continue;
		};
		if !rest.starts_with(export_run()) {
			if let Err(err) = std::fs::remove_file(entry.path()) {
				tracing::warn!(path = %entry.path().display(), %err, "could not remove an old export");
			}
		}
	}
}

/// An export of `db` in `source_dir`, without what a paired device may not
/// have of the source at `root`.
async fn export_database(
	context: Arc<CoreContext>,
	db: Arc<sd_store::SourceDb>,
	source_dir: PathBuf,
	root: PathBuf,
) -> anyhow::Result<Export> {
	// VACUUM INTO produces a consistent, compact single-file copy from one
	// read transaction; walkers keep writing meanwhile. The copy is
	// byte-identical for an unchanged store, which is what lets a resumed
	// fetch continue against a fresh export.
	let export = Export(source_dir.join(format!(
		"{EXPORT}{}-{}.db",
		export_run(),
		Uuid::now_v7().simple()
	)));
	sqlx::query("VACUUM INTO ?")
		.bind(export.0.to_string_lossy().into_owned())
		.execute(db.pool())
		.await?;

	let protected = Protected::of(&context).await;
	let runtime = tokio::runtime::Handle::current();
	// Matching every path of a large store would hold up the runtime.
	tokio::task::spawn_blocking(move || {
		let own = Own(protected.listed_under(&root));
		runtime.block_on(sd_store::filter::filter_copy(&export.0, &own))?;
		anyhow::Ok(export)
	})
	.await?
}

/// The snapshot at `path`, or the filtered copy of it a paired device may
/// have of the source at `root`, and the snapshot's own generation. The copy
/// is made when there is none for this source, generation and these folders.
fn open_filtered(
	protected: &Protected,
	path: &Path,
	source_id: Uuid,
	root: &Path,
) -> anyhow::Result<(std::fs::File, u64)> {
	use crate::ops::indexing::snapshot;
	use std::io::Seek;

	let mut file = std::fs::File::open(path)?;
	let meta = file.metadata()?;
	let generation = crate::infra::source_version::source_version(meta.len(), meta.modified()?);
	let mut folders = 0;
	let needed = snapshot::needs_filter(&file, root, |drive| {
		let listed = protected.listed_under(drive);
		folders = listed.fingerprint();
		move |path: &Path| listed.holds(path)
	})?;
	file.rewind()?;
	if !needed {
		return Ok((file, generation));
	}

	let mut hasher = blake3::Hasher::new();
	hasher.update(&folders.to_le_bytes());
	hasher.update(root.as_os_str().as_encoded_bytes());
	let covers = &hasher.finalize().to_hex()[..16];
	let own = format!("{PEER_COPY}{}-", source_id.simple());
	let copy = path.with_file_name(format!("{own}{generation:016x}-{covers}.snapshot"));
	if !copy.try_exists()? {
		// Copies of earlier snapshots. One still being sent stays readable
		// through its open handle.
		for entry in path
			.parent()
			.into_iter()
			.flat_map(std::fs::read_dir)
			.flatten()
		{
			let Ok(entry) = entry else { continue };
			let name = entry.file_name();
			let name = name.to_string_lossy();
			// Earlier builds named no source, and their copies covered the
			// whole drive.
			let unnamed = name
				.strip_prefix(PEER_COPY)
				.is_some_and(|rest| rest.find('-') == Some(16));
			if name.starts_with(&own) || unnamed {
				let _ = std::fs::remove_file(entry.path());
			}
		}
		snapshot::write_filtered(&file, &copy, root, |drive| {
			let listed = protected.listed_under(drive);
			move |path: &Path| listed.holds(path)
		})?;
	}
	Ok((std::fs::File::open(copy)?, generation))
}

/// Whether a file cannot be looked up because of what is at its path, rather
/// than because its drive is failing or going away.
fn never_readable(error: &std::io::Error) -> bool {
	#[cfg(unix)]
	if error.raw_os_error() == Some(libc::ELOOP) {
		return true;
	}
	// ERROR_CANT_RESOLVE_FILENAME, a loop of links.
	#[cfg(windows)]
	if error.raw_os_error() == Some(1921) {
		return true;
	}
	use std::io::ErrorKind::{InvalidFilename, PermissionDenied};
	matches!(error.kind(), PermissionDenied | InvalidFilename)
}

/// Hash an open file, emit its identity header, and stream its bytes from
/// `offset` to the end. Identity comes from the open handle, not the path: a
/// writer renaming a new file into place cannot change what this stream
/// carries, and the header must name what the stream holds rather than what
/// the listing that prompted the fetch believed. The header always describes
/// the whole file, so a receiver resuming at `offset` validates the same
/// generation and checksum a fresh fetch would.
async fn serve_file_with_identity<W: AsyncWrite + Send + Unpin>(
	send: &mut W,
	file: tokio::fs::File,
	generation: Option<u64>,
	database: bool,
	offset: u64,
) -> anyhow::Result<()> {
	let meta = file.metadata().await?;
	let len = meta.len();
	if len > MAX_SNAPSHOT_LEN {
		return write_frame(
			send,
			&ByteRangeResponse::Error(format!(
				"artifact of {len} bytes exceeds the transfer bound"
			)),
		)
		.await;
	}
	if offset > len {
		return write_frame(
			send,
			&ByteRangeResponse::Error(format!(
				"offset {offset} is past the end of a {len}-byte artifact"
			)),
		)
		.await;
	}
	let generation = generation.unwrap_or_else(|| {
		meta.modified()
			.map(|mtime| crate::infra::source_version::source_version(len, mtime))
			.unwrap_or(0)
	});

	let std_file = file.into_std().await;
	let hashed =
		tokio::task::spawn_blocking(move || -> std::io::Result<(std::fs::File, [u8; 32])> {
			use std::io::{Seek, SeekFrom};
			let mut hasher = blake3::Hasher::new();
			std::io::copy(&mut &std_file, &mut hasher)?;
			(&std_file).seek(SeekFrom::Start(offset))?;
			Ok((std_file, *hasher.finalize().as_bytes()))
		})
		.await?;
	let (std_file, checksum) = match hashed {
		Ok(pair) => pair,
		Err(err) => {
			return write_frame(
				send,
				&ByteRangeResponse::Error(format!("artifact unreadable: {err}")),
			)
			.await;
		}
	};
	let mut file = tokio::fs::File::from_std(std_file);

	let header = if database {
		ByteRangeResponse::DatabaseHeader {
			len,
			generation,
			checksum,
		}
	} else {
		ByteRangeResponse::SnapshotHeader {
			len,
			generation,
			checksum,
		}
	};
	write_frame(send, &header).await?;

	let mut buf = vec![0u8; 256 * 1024];
	let mut sent = offset;
	while sent < len {
		let want = (len - sent).min(buf.len() as u64) as usize;
		let n = file.read(&mut buf[..want]).await?;
		if n == 0 {
			// Short reads leave a short stream; the client's declared-length
			// accounting fails the transfer.
			break;
		}
		crate::service::mounts::replication::throttle()
			.acquire(n as u64)
			.await;
		send.write_all(&buf[..n]).await?;
		sent += n as u64;
	}
	Ok(())
}

/// A nested source's generation, from its store's revision. Zero, which
/// always transfers, when the store cannot be read.
async fn store_generation(
	cache: &crate::ops::indexing::volume_index::VolumeIndex,
	source_id: Uuid,
) -> u64 {
	let Some(db) = cache.read_store(source_id).await else {
		return 0;
	};
	match db.revision().await {
		Ok(revision) => export_generation(revision),
		Err(err) => {
			tracing::debug!(source = %source_id, %err, "store revision unreadable");
			0
		}
	}
}

/// The generation of an export of a store at `revision`.
fn export_generation(revision: sd_store::Revision) -> u64 {
	let mut hasher = blake3::Hasher::new();
	hasher.update(&revision_generation(revision).to_le_bytes());
	hasher.update(EXPORT_CONTENTS);
	let mut word = [0u8; 8];
	word.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
	u64::from_le_bytes(word).max(1)
}

/// How many records a source's store holds and the bytes of its files, or
/// neither while it holds none.
async fn store_totals(
	cache: &crate::ops::indexing::volume_index::VolumeIndex,
	source_id: Uuid,
) -> (Option<u64>, Option<u64>) {
	let Some(db) = cache.read_store(source_id).await else {
		return (None, None);
	};
	let totals: Result<(i64, Option<i64>), _> = sqlx::query_as(
		"SELECT (SELECT COUNT(*) FROM record),
		        (SELECT SUM(f.size) FROM facet_file f
		          JOIN record r ON r.uuid = f.record_uuid
		         WHERE r.type <> 'directory')",
	)
	.fetch_one(db.pool())
	.await;
	match totals {
		Ok((records, bytes)) if records > 0 => {
			(Some(records as u64), Some(bytes.unwrap_or(0).max(0) as u64))
		}
		_ => (None, None),
	}
}

/// Fold a store revision into a generation word. The store id takes part so
/// a store recreated from scratch never matches a copy of its predecessor.
/// Zero is reserved for "nothing to describe", which always transfers.
pub(crate) fn revision_generation(revision: sd_store::Revision) -> u64 {
	let mut hasher = blake3::Hasher::new();
	hasher.update(revision.store_id.as_bytes());
	hasher.update(&revision.value.to_le_bytes());
	let mut word = [0u8; 8];
	word.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
	u64::from_le_bytes(word).max(1)
}

#[async_trait]
impl super::ProtocolHandler for ByteRangeProtocolHandler {
	fn protocol_name(&self) -> &str {
		BYTERANGE_PROTOCOL_NAME
	}

	async fn handle_stream(
		&self,
		mut send: Box<dyn AsyncWrite + Send + Unpin>,
		mut recv: Box<dyn AsyncRead + Send + Unpin>,
		remote_node_id: EndpointId,
	) {
		// Only paired devices are served; the registry is the trust set.
		let lease = {
			let registry = self.device_registry.read().await;
			registry.lease_for_node(remote_node_id)
		};
		let Some(lease) = lease else {
			let _ = write_frame(
				&mut send,
				&ByteRangeResponse::Error("device not paired".into()),
			)
			.await;
			return;
		};
		let mut send = lease.guard(send);
		let mut recv = lease.guard(recv);

		let request: ByteRangeRequest = match read_frame(&mut recv).await {
			Ok(r) => r,
			Err(err) => {
				tracing::debug!("byterange: bad request frame: {err}");
				return;
			}
		};

		if let Err(err) = self.respond(request, &mut send).await {
			tracing::debug!("byterange: response failed: {err}");
		}
		let _ = send.flush().await;
	}

	fn as_any(&self) -> &dyn std::any::Any {
		self
	}

	async fn handle_request(
		&self,
		_from_device: Uuid,
		_request_data: Vec<u8>,
	) -> crate::service::network::Result<Vec<u8>> {
		Err(crate::service::network::NetworkingError::Protocol(
			"byterange is stream-only".into(),
		))
	}

	async fn handle_response(
		&self,
		_from_device: Uuid,
		_from_node: EndpointId,
		_response_data: Vec<u8>,
	) -> crate::service::network::Result<()> {
		Ok(())
	}

	async fn handle_event(
		&self,
		_event: super::ProtocolEvent,
	) -> crate::service::network::Result<()> {
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A paired device reaches byterange with no grant and no peer policy,
	/// so every request must leave the serving device's files as they are.
	/// The match has no wildcard: a new variant does not compile until it is
	/// placed here, and one that changes files must not be.
	#[test]
	fn every_request_is_read_only() {
		fn read_only(request: &ByteRangeRequest) -> bool {
			match request {
				ByteRangeRequest::Stat { .. }
				| ByteRangeRequest::Read { .. }
				| ByteRangeRequest::ListSources
				| ByteRangeRequest::FetchSnapshot { .. }
				| ByteRangeRequest::DeviceSummary
				| ByteRangeRequest::FetchDatabase { .. }
				| ByteRangeRequest::DeviceFacts
				| ByteRangeRequest::FetchTiles { .. }
				| ByteRangeRequest::FetchSidecars { .. }
				| ByteRangeRequest::FetchSnapshotFrom { .. }
				| ByteRangeRequest::FetchDatabaseFrom { .. } => true,
			}
		}
		assert!(read_only(&ByteRangeRequest::ListSources));
	}

	/// A source that holds Spacedrive's own folders does not serve them.
	#[tokio::test]
	async fn spacedrives_own_folders_are_not_served() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let id = context
			.volume_index()
			.register_source_in(Some(fixture.library.id()), &context.data_dir, None)
			.await
			.expect("registered");
		let root = context.volume_index().source_root(id).expect("root");
		let registry = DeviceRegistry::new(
			context.device_manager.clone(),
			context.key_manager.clone(),
			Arc::new(crate::service::network::utils::logging::SilentLogger),
		);
		let handler = ByteRangeProtocolHandler::new(context, Arc::new(RwLock::new(registry)));

		std::fs::write(fixture.source.join("a.txt"), "a").expect("file");
		assert!(handler
			.locate_path(&fixture.source.join("a.txt"))
			.await
			.is_ok());
		assert_eq!(
			handler.locate_path(&root.join("libraries")).await,
			Err("path is not served to paired devices".to_string())
		);
	}

	/// One answer to a paired device: the position and id of each row, or the
	/// error it was sent.
	async fn sidecar_answer(
		handler: &ByteRangeProtocolHandler,
		node: EndpointId,
		source_id: Uuid,
		after: u64,
		limit: u32,
	) -> Result<Vec<(u64, Uuid)>, String> {
		use crate::service::network::protocol::ProtocolHandler;
		let mut request = Vec::new();
		let fetch = ByteRangeRequest::FetchSidecars {
			source_id,
			after,
			limit,
		};
		write_frame(&mut request, &fetch).await.expect("request");
		let (send, mut answer) = tokio::io::duplex(1024 * 1024);
		let recv = Box::new(std::io::Cursor::new(request));
		let serve = handler.handle_stream(Box::new(send), recv, node);
		let read = async {
			let rows = match read_frame(&mut answer).await.expect("page") {
				ByteRangeResponse::SidecarPage { rows, .. } => rows,
				ByteRangeResponse::Error(error) => return Err(error),
				other => panic!("expected a page, got {other:?}"),
			};
			let mut got = Vec::new();
			for _ in 0..rows {
				let row = read_frame(&mut answer).await.expect("row");
				let ByteRangeResponse::Sidecar { seq, uuid, len, .. } = row else {
					panic!("expected a sidecar, got {row:?}");
				};
				let mut webp = vec![0; len as usize];
				answer.read_exact(&mut webp).await.expect("bytes");
				got.push((seq, uuid));
			}
			Ok(got)
		};
		tokio::join!(serve, read).1
	}

	/// Every row a paired device gets for `source_id`, read page by page the
	/// way a replica reads them.
	async fn fetched_sidecars(
		handler: &ByteRangeProtocolHandler,
		node: EndpointId,
		source_id: Uuid,
		limit: u32,
	) -> Vec<Uuid> {
		let mut all = Vec::new();
		let mut after = 0;
		loop {
			let got = sidecar_answer(handler, node, source_id, after, limit)
				.await
				.expect("a page");
			after = got.last().map_or(after, |(seq, _)| *seq);
			let short = got.len() < limit as usize;
			all.extend(got.into_iter().map(|(_, uuid)| uuid));
			if short {
				return all;
			}
		}
	}

	/// The serving side, with one paired device and the node it calls from.
	async fn paired_handler(context: &Arc<CoreContext>) -> (ByteRangeProtocolHandler, EndpointId) {
		use crate::service::network::device::{DeviceInfo, DeviceType, PairingType, SessionKeys};
		use crate::service::network::utils::identity::NetworkFingerprint;

		let node = iroh::SecretKey::from_bytes(&[7; 32]).public();
		let mut registry = DeviceRegistry::new(
			context.device_manager.clone(),
			context.key_manager.clone(),
			Arc::new(crate::service::network::utils::logging::SilentLogger),
		);
		let device_id = Uuid::now_v7();
		let info = DeviceInfo {
			device_id,
			device_name: "peer".to_string(),
			device_slug: "peer".to_string(),
			device_type: DeviceType::Desktop,
			os_version: "test".to_string(),
			app_version: "test".to_string(),
			network_fingerprint: NetworkFingerprint {
				node_id: node.to_string(),
				public_key_hash: "test".to_string(),
			},
			last_seen: Utc::now(),
		};
		let keys = SessionKeys::from_shared_secret(vec![7; 32]);
		registry
			.complete_pairing(device_id, info, keys, None, PairingType::Direct, None, None)
			.await
			.expect("paired");
		let handler =
			ByteRangeProtocolHandler::new(context.clone(), Arc::new(RwLock::new(registry)));
		(handler, node)
	}

	/// Put `path` in its drive's map as `kind`, with the id its record has.
	async fn map_entry(
		context: &CoreContext,
		path: &Path,
		kind: crate::ops::indexing::state::EntryKind,
		uuid: Uuid,
	) {
		let metadata = crate::ops::indexing::metadata::EntryMetadata {
			path: path.to_path_buf(),
			kind,
			size: 1,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};
		let arena = context.volume_index().resolve_index(path);
		let mut arena = arena.write().await;
		arena
			.add_entry(path.to_path_buf(), uuid, metadata)
			.expect("entry");
		arena.set_uuid(path, uuid);
	}

	/// Tiles this device made for files in Spacedrive's own folders stay here;
	/// the rest of the source's are served, and none while its folder is away.
	#[tokio::test]
	async fn sidecars_of_spacedrives_own_folders_are_left_out() {
		use crate::ops::files::fixture::{Fixture, T};
		use crate::ops::indexing::state::EntryKind;
		use crate::service::thumbs::{GenerationOutcome, ThumbnailGenerationMode};

		let fixture = Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let data_id = index
			.register_source_in(Some(fixture.library.id()), &context.data_dir, None)
			.await
			.expect("registered");
		let data = index.source_root(data_id).expect("root");
		let source_id = index.source_id_for(&fixture.source).expect("source");

		let (handler, node) = paired_handler(&context).await;

		// Each source starts and ends with files that are left out.
		let cases = [
			(
				source_id,
				fixture.source.clone(),
				[
					("Old.sdlibrary/a.png", false),
					("drive/.spacedrive/sources/one/b.png", false),
					("c.png", true),
					("photos/d.png", true),
					("Old.sdlibrary/e.png", false),
				],
			),
			(
				data_id,
				data,
				[
					("own/a.png", false),
					("b.png", false),
					("spaces/one/c.png", true),
					("spaces/one/d.png", true),
					("own/e.png", false),
				],
			),
		];
		let mut expected = Vec::new();
		for (id, root, files) in &cases {
			let entries = files.map(|(path, _)| (path, FileKind::File, 1, T, None, None, None));
			fixture.index(root, &entries).await;
			let db = index.store_for(root).await.expect("store");
			let mut open = Vec::new();
			for (name, served) in files {
				let path = root.join(name);
				std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
				image::RgbaImage::new(4, 4).save(&path).expect("image");
				let uuid = db
					.db()
					.resolve_path(name)
					.await
					.expect("lookup")
					.expect("recorded");
				map_entry(&context, &path, EntryKind::File, uuid).await;
				let made = context
					.thumbs
					.generate_one(&path, ThumbnailGenerationMode::Force)
					.await;
				assert_eq!(made, GenerationOutcome::Generated, "{name}");
				if *served {
					open.push(uuid);
				}
			}
			let (_, held) = context
				.thumbs
				.sidecar_rows(*id, 0, MAX_SIDECAR_PAGE)
				.await
				.expect("rows");
			assert_eq!(held.len(), files.len(), "this device holds every tile");
			for limit in [1, 2, MAX_SIDECAR_PAGE] {
				let got = fetched_sidecars(&handler, node, *id, limit).await;
				assert_eq!(got, open, "pages of {limit}");
			}
			expected.push(open);
		}

		// A tile with no record left has no path to check.
		let store = index.store_for(&fixture.source).await.expect("store");
		let file = crate::infra::source_dirs::SourceDirs::under_data_dir(&context.data_dir)
			.expect("dirs")
			.sidecars_file(source_id);
		let tiles = context.thumbs.sidecar_store(&file).await.expect("tiles");
		let tile = tiles
			.read(expected[0][0])
			.await
			.expect("read")
			.expect("held");
		tiles
			.record(vec![(Uuid::now_v7(), tile)])
			.await
			.expect("recorded");
		assert_eq!(
			fetched_sidecars(&handler, node, source_id, MAX_SIDECAR_PAGE).await,
			expected[0]
		);
		drop(store);

		// With the folder away nothing is sent, and other sources still are.
		let away = fixture.source.with_file_name("away");
		std::fs::rename(&fixture.source, &away).expect("moved");
		assert!(index
			.sources()
			.iter()
			.any(|source| source.id == source_id && !source.attached));
		assert_eq!(
			sidecar_answer(&handler, node, source_id, 0, MAX_SIDECAR_PAGE).await,
			Err(SOURCE_AWAY.to_string())
		);
		assert_eq!(
			fetched_sidecars(&handler, node, data_id, MAX_SIDECAR_PAGE).await,
			expected[1]
		);
		std::fs::rename(&away, &fixture.source).expect("returned");
		for limit in [1, 2, MAX_SIDECAR_PAGE] {
			let got = fetched_sidecars(&handler, node, source_id, limit).await;
			assert_eq!(got, expected[0], "returned, pages of {limit}");
		}
	}

	/// A source of the fixture with a tile made for each of `names`.
	async fn tiled(
		fixture: &crate::ops::files::fixture::Fixture,
		names: &[&'static str],
	) -> (Uuid, HashMap<&'static str, Uuid>) {
		use crate::ops::files::fixture::T;
		use crate::ops::indexing::state::EntryKind;
		use crate::service::thumbs::{GenerationOutcome, ThumbnailGenerationMode};

		let (context, root) = (&fixture.core.context, &fixture.source);
		let index = context.volume_index();
		let mut entries = Vec::new();
		for name in names {
			let path = root.join(name);
			std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
			// A link the test made is recorded as one.
			let link = path
				.symlink_metadata()
				.is_ok_and(|meta| meta.file_type().is_symlink());
			if !link {
				image::RgbaImage::new(4, 4).save(&path).expect("image");
			}
			let (kind, target) = match link {
				true => (FileKind::Symlink, Some("own")),
				false => (FileKind::File, None),
			};
			entries.push((*name, kind, 1, T, None, None, target));
		}
		fixture.index(root, &entries).await;
		let store = index.store_for(root).await.expect("store");
		let mut ids = HashMap::new();
		for (name, kind, ..) in &entries {
			let uuid = store.db().resolve_path(name).await.expect("lookup");
			let uuid = uuid.expect("recorded");
			let kind = match kind {
				FileKind::Symlink => EntryKind::Symlink,
				_ => EntryKind::File,
			};
			let path = root.join(name);
			map_entry(context, &path, kind, uuid).await;
			let made = context
				.thumbs
				.generate_one(&path, ThumbnailGenerationMode::Force)
				.await;
			assert_eq!(made, GenerationOutcome::Generated, "{name}");
			ids.insert(*name, uuid);
		}
		(index.source_id_for(root).expect("source"), ids)
	}

	/// Every tile the source holds, beside the path of its file.
	async fn located(
		context: &CoreContext,
		root: &Path,
		source_id: Uuid,
		ids: &HashMap<&'static str, Uuid>,
	) -> Vec<(PathBuf, SidecarRow)> {
		let (_, rows) = context
			.thumbs
			.sidecar_rows(source_id, 0, MAX_SIDECAR_PAGE)
			.await
			.expect("rows");
		rows.into_iter()
			.map(|row| {
				let (name, _) = ids.iter().find(|(_, id)| **id == row.uuid).expect("named");
				(root.join(name), row)
			})
			.collect()
	}

	/// What a tile was made from cannot be checked while the source is
	/// unavailable, whatever its record says by then.
	#[cfg(unix)]
	#[tokio::test]
	async fn no_sidecars_are_sent_while_the_source_is_unavailable() {
		use crate::ops::files::fixture::{Fixture, T};

		let fixture = Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let root = &fixture.source;
		let (handler, node) = paired_handler(&context).await;

		let own = context.data_dir.join("own");
		std::fs::create_dir_all(&own).expect("folder");
		std::fs::create_dir_all(root.join("photos")).expect("folder");
		image::RgbaImage::new(4, 4)
			.save(own.join("b.png"))
			.expect("image");
		std::os::unix::fs::symlink(own.join("b.png"), root.join("photos/c.png")).expect("link");
		let (source_id, ids) = tiled(&fixture, &["a.png", "photos/c.png", "z.png"]).await;
		let ordinary = vec![ids["a.png"], ids["z.png"]];
		let served = |when: &'static str| {
			let (handler, ordinary) = (&handler, &ordinary);
			async move {
				for limit in [1, 2, MAX_SIDECAR_PAGE] {
					let got = fetched_sidecars(handler, node, source_id, limit).await;
					assert_eq!(&got, ordinary, "{when}, pages of {limit}");
				}
			}
		};
		served("at first").await;

		// An ordinary file takes the path, and the record with it.
		std::fs::rename(root.join("photos"), root.join("before")).expect("moved");
		std::fs::create_dir(root.join("photos")).expect("folder");
		image::RgbaImage::new(64, 64)
			.save(root.join("photos/c.png"))
			.expect("image");
		let entry = ("photos/c.png", FileKind::File, 2, T, None, None, None);
		fixture.index(root, &[entry]).await;
		let store = index.store_for(root).await.expect("store");
		let recorded = store.db().resolve_path("photos/c.png").await;
		assert_eq!(recorded.expect("lookup"), Some(ids["photos/c.png"]));
		served("replaced").await;

		let refused = |when: &'static str| {
			let handler = &handler;
			async move {
				for (after, limit) in [(0, 1), (0, MAX_SIDECAR_PAGE), (2, 1)] {
					let got = sidecar_answer(handler, node, source_id, after, limit).await;
					assert_eq!(got, Err(SOURCE_AWAY.to_string()), "{when}, after {after}");
				}
			}
		};
		let away = root.with_file_name("away");
		std::fs::rename(root, &away).expect("moved");
		refused("root missing").await;
		std::fs::rename(&away, root).expect("returned");
		served("root returned").await;
	}

	/// A drive that is away sends nothing while its folders are still there,
	/// nor does one that reads as mounted when only its folder is left.
	#[tokio::test]
	async fn no_sidecars_are_sent_while_the_drive_is_away() {
		use crate::ops::indexing::sources::VolumeAnchor;

		let mut fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let (handler, node) = paired_handler(&context).await;
		let library = Some(fixture.library.id());

		// Drives only this process knows. The first is mounted where the
		// scratch folder's own drive is.
		let root = fixture.source.with_file_name("on a drive");
		std::fs::create_dir(&root).expect("folder");
		let mount = root
			.ancestors()
			.find(|path| crate::volume::utils::is_mount_point(path))
			.expect("a mount point")
			.to_path_buf();
		let drive = VolumeAnchor {
			uuid: Uuid::now_v7(),
			mount_point: mount.clone(),
		};
		let uuid = drive.uuid;
		index
			.register_source_in(library, &root, Some(drive))
			.await
			.expect("registered");
		index
			.volume_state_changed(uuid, &mount, VolumeState::Mounted)
			.await;
		fixture.source = root.clone();
		let (source_id, ids) = tiled(&fixture, &["a.png", "b.png"]).await;
		let all = [ids["a.png"], ids["b.png"]];
		assert_eq!(fetched_sidecars(&handler, node, source_id, 1).await, all);

		for state in [VolumeState::Unmounted, VolumeState::Locked] {
			index.volume_state_changed(uuid, &mount, state).await;
			assert!(root.join("a.png").exists());
			let got = sidecar_answer(&handler, node, source_id, 0, MAX_SIDECAR_PAGE).await;
			assert_eq!(got, Err(SOURCE_AWAY.to_string()), "{state:?}");
			index
				.volume_state_changed(uuid, &mount, VolumeState::Mounted)
				.await;
			assert_eq!(fetched_sidecars(&handler, node, source_id, 1).await, all);
		}

		let left = root.with_file_name("left behind");
		std::fs::create_dir(&left).expect("folder");
		let drive = VolumeAnchor {
			uuid: Uuid::now_v7(),
			mount_point: left.clone(),
		};
		let uuid = drive.uuid;
		let left_id = index
			.register_source_in(library, &left, Some(drive))
			.await
			.expect("registered");
		index
			.volume_state_changed(uuid, &left, VolumeState::Mounted)
			.await;
		assert!(index
			.sources()
			.iter()
			.any(|s| s.id == left_id && s.attached));
		assert_eq!(
			sidecar_answer(&handler, node, left_id, 0, MAX_SIDECAR_PAGE).await,
			Err(SOURCE_AWAY.to_string())
		);
	}

	/// A source that leaves, or has its root replaced, once a page was started
	/// fails the page rather than ending it early.
	#[tokio::test]
	async fn a_source_that_leaves_partway_fails_the_page() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let root = &fixture.source;
		let (handler, node) = paired_handler(&context).await;
		let (source_id, ids) = tiled(&fixture, &["a.png", "b.png"]).await;

		let away = root.with_file_name("away");
		for replaced in [false, true] {
			let (source, reached) = handler.reach_source(source_id).await.expect("there");
			std::fs::rename(root, &away).expect("moved");
			if replaced {
				std::fs::create_dir(root).expect("folder");
			}
			let page = handler
				.sidecar_page(&source, &reached, 0, MAX_SIDECAR_PAGE)
				.await;
			let error = page.expect_err("an error, not a short page");
			assert_eq!(error.to_string(), SOURCE_AWAY, "replaced: {replaced}");
			if replaced {
				std::fs::remove_dir(root).expect("removed");
			}
			std::fs::rename(&away, root).expect("returned");
			drop(reached);
		}
		assert_eq!(
			fetched_sidecars(&handler, node, source_id, 1).await,
			[ids["a.png"], ids["b.png"]]
		);
	}

	/// One folder that cannot be read leaves out its own files. A root that
	/// cannot be read fails the page.
	#[cfg(unix)]
	#[tokio::test]
	async fn an_unreadable_folder_does_not_hold_up_the_source() {
		use std::os::unix::fs::PermissionsExt;

		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let root = &fixture.source;
		let (handler, node) = paired_handler(&context).await;
		let names = ["a.png", "closed/b.png", "z.png"];
		let (source_id, ids) = tiled(&fixture, &names).await;
		let allow = |path: &Path, mode| {
			std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode")
		};

		let closed = root.join("closed");
		allow(&closed, 0o000);
		// The superuser reads everything. Written past the test harness, which
		// hides what a passing test prints.
		if closed.join("b.png").symlink_metadata().is_ok() {
			allow(&closed, 0o755);
			use std::io::Write;
			let note = "SKIPPED an_unreadable_folder_does_not_hold_up_the_source: run as superuser";
			writeln!(std::io::stderr(), "{note}").expect("stderr");
			return;
		}
		let partly = fetched_sidecars(&handler, node, source_id, 1).await;
		allow(&closed, 0o755);
		assert_eq!(partly, [ids["a.png"], ids["z.png"]]);

		for mode in [0o000, 0o444] {
			allow(root, mode);
			let got = sidecar_answer(&handler, node, source_id, 0, MAX_SIDECAR_PAGE).await;
			allow(root, 0o755);
			assert_eq!(got, Err(SOURCE_AWAY.to_string()), "{mode:o}");
		}
		assert_eq!(
			fetched_sidecars(&handler, node, source_id, 1).await,
			names.map(|name| ids[name])
		);
	}

	/// A row's file is looked up at one resolved path. A linked folder of
	/// ordinary files is served.
	#[cfg(unix)]
	#[tokio::test]
	async fn sidecar_rows_use_one_resolved_path() {
		use crate::service::thumbs::made_from;
		use std::os::unix::fs::symlink;

		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let root = &fixture.source;
		let (handler, node) = paired_handler(&context).await;
		let own = context.data_dir.join("own");
		let elsewhere = root.with_file_name("elsewhere");
		for (folder, link) in [(&own, "folder"), (&elsewhere, "linked")] {
			std::fs::create_dir_all(folder).expect("folder");
			symlink(folder, root.join(link)).expect("link");
		}
		let names = ["a.png", "folder/b.png", "linked/c.png"];
		let (source_id, ids) = tiled(&fixture, &names).await;
		let ordinary = [ids["a.png"], ids["linked/c.png"]];
		assert_eq!(
			fetched_sidecars(&handler, node, source_id, 1).await,
			ordinary
		);

		let located = located(&context, root, source_id, &ids).await;
		let protected = Protected::of(&context).await;
		let none = HashSet::new();
		let (open, failed, _) = open_rows(&protected, located, &none, |folder, file, version| {
			let made = made_from(folder, file, version);
			for (name, link) in [("b.png", "folder"), ("c.png", "linked")] {
				if file == name {
					std::fs::rename(root.join(link), root.join("moved ".to_string() + link))
						.expect("moved");
				}
			}
			made
		});
		assert!(failed.is_empty());
		let open: Vec<Uuid> = open.iter().map(|row| row.uuid).collect();
		assert_eq!(open, ordinary);
	}

	/// What takes a folder's place while its file is looked up is not read.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_row_is_looked_up_in_the_folder_that_was_opened() {
		use crate::service::thumbs::made_from;
		use std::os::unix::fs::symlink;

		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let root = &fixture.source;
		let own = context.data_dir.join("own");
		std::fs::create_dir_all(&own).expect("folder");
		let folder = root.join("folder");
		symlink(&own, &folder).expect("link");
		let (source_id, ids) = tiled(&fixture, &["folder/b.png"]).await;
		std::fs::remove_file(&folder).expect("removed");
		std::fs::create_dir(&folder).expect("folder");

		let located = located(&context, root, source_id, &ids).await;
		let protected = Protected::of(&context).await;
		let looked = std::cell::Cell::new(false);
		let none = HashSet::new();
		let (open, failed, _) = open_rows(&protected, located, &none, |opened, file, version| {
			std::fs::remove_dir(&folder).expect("removed");
			symlink(&own, &folder).expect("link");
			looked.set(true);
			made_from(opened, file, version)
		});
		assert!(looked.get());
		assert!(open.is_empty() && failed.is_empty());
	}

	/// Files that are gone or cannot be read for what they are leave out only
	/// themselves. Any other error fails the page.
	#[cfg(unix)]
	#[tokio::test]
	async fn only_lasting_errors_leave_a_row_out() {
		use crate::service::thumbs::made_from;
		use std::io::{Error, ErrorKind};

		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let root = &fixture.source;
		let (source_id, ids) = tiled(&fixture, &["a.png", "b.png"]).await;
		let protected = Protected::of(&context).await;
		std::os::unix::fs::symlink(root.join("loop"), root.join("loop")).expect("link");

		let none = HashSet::new();
		let long = "n".repeat(4096);
		for folder in ["gone", "a.png", "loop", long.as_str()] {
			let mut located = located(&context, root, source_id, &ids).await;
			located[0].0 = root.join(folder).join("a.png");
			let (open, failed, _) = open_rows(&protected, located, &none, made_from);
			assert!(failed.is_empty(), "{folder:.10}");
			let open: Vec<Uuid> = open.iter().map(|row| row.uuid).collect();
			assert_eq!(open, [ids["b.png"]], "{folder:.10}");
		}

		let cases = [
			(Error::from(ErrorKind::PermissionDenied), true),
			(Error::from(ErrorKind::InvalidFilename), true),
			(Error::from_raw_os_error(libc::ELOOP), true),
			(Error::from_raw_os_error(libc::EIO), false),
			(Error::from(ErrorKind::TimedOut), false),
		];
		for (error, left_out) in cases {
			let case = error.to_string();
			let error = std::cell::Cell::new(Some(error));
			let located = located(&context, root, source_id, &ids).await;
			let (open, failed, _) =
				open_rows(&protected, located, &none, |folder, file, version| {
					match file == "a.png" {
						true => Err(error.take().expect("read once")),
						false => made_from(folder, file, version),
					}
				});
			let open: Vec<Uuid> = open.iter().map(|row| row.uuid).collect();
			assert_eq!(open, [ids["b.png"]], "{case}");
			let failed: Vec<Uuid> = failed.iter().map(|(uuid, _)| *uuid).collect();
			let expected = match left_out {
				true => vec![],
				false => vec![ids["a.png"]],
			};
			assert_eq!(failed, expected, "{case}");
		}
	}

	#[cfg(windows)]
	#[test]
	fn a_loop_of_links_is_never_readable() {
		assert!(never_readable(&std::io::Error::from_raw_os_error(1921)));
		assert!(!never_readable(&std::io::Error::from_raw_os_error(21)));
	}

	/// The rows of a page read at `now` while `failing` cannot be looked up, or
	/// `None` when the page fails.
	async fn page_at(
		handler: &ByteRangeProtocolHandler,
		context: &CoreContext,
		protected: &Arc<Protected>,
		source: &SourceStatus,
		ids: &HashMap<&'static str, Uuid>,
		now: Instant,
		failing: &'static [&'static str],
	) -> Option<Vec<Uuid>> {
		use crate::service::thumbs::made_from;

		let index = context.volume_index();
		let root = index.source_root(source.id).expect("root");
		let located = located(context, &root, source.id, ids).await;
		let looks = move |folder: &Directory, file: &OsStr, version| match failing
			.iter()
			.any(|name| file == *name)
		{
			true => Err(std::io::ErrorKind::TimedOut.into()),
			false => made_from(folder, file, version),
		};
		let open = handler
			.open_sidecars_at(protected, source, located, now, looks)
			.await;
		open.ok()
			.map(|rows| rows.iter().map(|row| row.uuid).collect())
	}

	/// A file that keeps failing is left out of the page once it has done so
	/// for long enough. Until then, and while the source does not answer, the
	/// page fails and a replica asks again.
	#[tokio::test]
	async fn a_file_that_keeps_failing_is_left_out() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let root = &fixture.source;
		let (handler, _) = paired_handler(&context).await;
		let (source_id, ids) = tiled(&fixture, &["a.png", "b.png"]).await;
		let (source, _) = handler.reach_source(source_id).await.expect("there");
		let protected = Arc::new(Protected::of(&context).await);
		let start = Instant::now();
		let page = |after: u64, fails: bool| {
			let failing: &[&str] = if fails { &["a.png"] } else { &[] };
			let now = start + Duration::from_secs(after);
			page_at(&handler, &context, &protected, &source, &ids, now, failing)
		};
		let (both, one) = (
			Some(vec![ids["a.png"], ids["b.png"]]),
			Some(vec![ids["b.png"]]),
		);

		// Often, but not for long.
		for after in [0, 1, 2, 3, 59] {
			assert_eq!(page(after, true).await, None, "{after}");
		}
		// It reads again: nothing was lost, and the count starts over.
		assert_eq!(page(60, false).await, both);
		for after in [100, 130, 159] {
			assert_eq!(page(after, true).await, None, "{after}");
		}
		assert_eq!(page(160, true).await, one);
		assert_eq!(page(161, true).await, one);

		// With the source away the file is not to blame.
		let away = root.with_file_name("away");
		std::fs::rename(root, &away).expect("moved");
		std::fs::create_dir(root).expect("folder");
		std::fs::remove_dir(root).expect("removed");
		assert!(!answers(root));
		std::fs::rename(&away, root).expect("returned");
		assert!(answers(root));
		assert_eq!(page(162, false).await, both);

		// Failures far apart are not one lasting failure.
		let day = FAILURE_FORGOTTEN.as_secs();
		for after in [1_000, 1_000 + day, 1_000 + 2 * day, 1_000 + 3 * day] {
			assert_eq!(page(after, true).await, None, "{after}");
		}
	}

	/// A file that reads fine between errors stays in the page, even beside one
	/// that always fails.
	#[tokio::test]
	async fn errors_between_good_reads_do_not_add_up() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let (handler, _) = paired_handler(&context).await;
		let (source_id, ids) = tiled(&fixture, &["a.png", "b.png"]).await;
		let (source, _) = handler.reach_source(source_id).await.expect("there");
		let protected = Arc::new(Protected::of(&context).await);
		let start = Instant::now();
		let page = |source, after: u64, failing| {
			let now = start + Duration::from_secs(after);
			page_at(&handler, &context, &protected, source, &ids, now, failing)
		};
		let healthy = Some(vec![ids["b.png"]]);

		for after in [0, 30, 60] {
			assert_eq!(page(&source, after, &["a.png"]).await, None, "{after}");
		}
		assert_eq!(page(&source, 90, &["a.png"]).await, healthy);
		for hour in 1..=6 {
			let after = hour * 3600;
			let both = page(&source, after, &["a.png", "b.png"]).await;
			assert_eq!(both, None, "hour {hour}");
			let one = page(&source, after + 30, &["a.png"]).await;
			assert_eq!(one, healthy, "hour {hour}");
		}

		// A source that does not answer fails the page, whatever its files did.
		let mut away = source.clone();
		away.root = source.root.join("away");
		assert_eq!(page(&away, 6 * 3600 + 60, &["a.png"]).await, None);
	}

	/// Errors from days ago do not make a new one lasting.
	#[tokio::test]
	async fn old_errors_are_forgotten() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let (handler, _) = paired_handler(&context).await;
		let (source_id, ids) = tiled(&fixture, &["a.png", "b.png"]).await;
		let (source, _) = handler.reach_source(source_id).await.expect("there");
		let protected = Arc::new(Protected::of(&context).await);
		let start = Instant::now();
		let page = |after: u64| {
			let now = start + Duration::from_secs(after);
			page_at(
				&handler,
				&context,
				&protected,
				&source,
				&ids,
				now,
				&["a.png"],
			)
		};
		let later = 3 * FAILURE_FORGOTTEN.as_secs();
		for after in [0, 30, 60, later, later + 30, later + 60] {
			assert_eq!(page(after).await, None, "{after}");
		}
		assert_eq!(page(later + 90).await, Some(vec![ids["b.png"]]));
	}

	/// The files a tile may be made from, and when one is no longer the file
	/// that was asked for.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_tile_is_made_from_the_file_that_was_checked() {
		use std::os::unix::fs::symlink;

		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		// One source that holds the data folder, so a link stays inside it.
		let root = context.data_dir.canonicalize().expect("root");
		std::fs::create_dir_all(root.join("own")).expect("folder");
		std::fs::create_dir_all(root.join("spaces/one/photos")).expect("folder");
		std::fs::write(root.join("own/a.png"), "own").expect("file");
		std::fs::write(root.join("spaces/one/photos/a.png"), "photo").expect("file");
		symlink("photos", root.join("spaces/one/linked")).expect("link");
		symlink("../../own", root.join("spaces/one/other")).expect("link");
		let file = |relative: &str| {
			let (root, relative) = (root.clone(), PathBuf::from(relative));
			let context = &context;
			async move { tile_file(Protected::of(context).await, root, relative) }
		};
		for closed in [
			"own/a.png",
			"spaces/one/other/a.png",
			"spaces/one/photos",
			"gone.png",
		] {
			assert!(file(closed).await.is_none(), "{closed}");
		}

		let photos = root.join("spaces/one/photos");
		for asked in ["spaces/one/photos/a.png", "spaces/one/linked/a.png"] {
			let found = file(asked).await.expect("a file");
			assert_eq!(
				(&found.path, found.len),
				(&photos.join("a.png"), 5),
				"{asked}"
			);
			assert!((found.unchanged)(), "{asked}");

			let found = file(asked).await.expect("a file");
			let aside = photos.with_file_name("aside");
			std::fs::rename(&photos, &aside).expect("moved");
			symlink(root.join("own"), &photos).expect("link");
			assert!(!(found.unchanged)(), "{asked} replaced");
			std::fs::remove_file(&photos).expect("removed");
			std::fs::rename(&aside, &photos).expect("returned");

			let found = file(asked).await.expect("a file");
			std::fs::write(photos.join("a.png"), "other").expect("file");
			std::fs::write(photos.join("a.png"), "longer").expect("file");
			assert!(!(found.unchanged)(), "{asked} written");
			std::fs::write(photos.join("a.png"), "photo").expect("file");
		}
	}

	/// The artifact a paired device gets for `request`: its length,
	/// generation and checksum, and the bytes that follow.
	async fn artifact(
		handler: &ByteRangeProtocolHandler,
		node: EndpointId,
		request: ByteRangeRequest,
	) -> ((u64, u64, [u8; 32]), Vec<u8>) {
		use crate::service::network::protocol::ProtocolHandler;
		let mut frame = Vec::new();
		write_frame(&mut frame, &request).await.expect("request");
		let (send, mut answer) = tokio::io::duplex(1024 * 1024);
		let recv = Box::new(std::io::Cursor::new(frame));
		let serve = handler.handle_stream(Box::new(send), recv, node);
		let read = async {
			let header = match read_frame(&mut answer).await.expect("header") {
				ByteRangeResponse::SnapshotHeader {
					len,
					generation,
					checksum,
				}
				| ByteRangeResponse::DatabaseHeader {
					len,
					generation,
					checksum,
				} => (len, generation, checksum),
				other => panic!("expected an artifact, got {other:?}"),
			};
			let mut bytes = Vec::new();
			answer.read_to_end(&mut bytes).await.expect("bytes");
			(header, bytes)
		};
		tokio::join!(serve, read).1
	}

	/// Index files leave out Spacedrive's own folders, and are otherwise what
	/// a replica expects: whole, resumable, and of the listed generation.
	#[tokio::test]
	async fn index_files_leave_out_spacedrives_own_folders() {
		use crate::ops::files::fixture::{Fixture, T};
		use crate::ops::indexing::{sources::VolumeAnchor, state::EntryKind, Arena};

		let mut fixture = Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let (handler, node) = paired_handler(&context).await;

		// A drive only this process knows, whose source is all of it.
		let root = fixture.source.with_file_name("drive");
		std::fs::create_dir(&root).expect("folder");
		let drive = VolumeAnchor {
			uuid: Uuid::now_v7(),
			mount_point: root.clone(),
		};
		let source_id = index
			.register_source_in(Some(fixture.library.id()), &root, Some(drive))
			.await
			.expect("registered");
		fixture.source = root.clone();
		let listed = |handler| {
			let info = listing(handler, node);
			async move {
				let sources = info.await;
				let source = sources.into_iter().find(|source| source.id == source_id);
				source.expect("listed").generation
			}
		};

		let (open, own) = (
			["a.txt", "photos/b.png"],
			[
				"Old.sdlibrary/library-file.db",
				"Old.sdlibrary/deep/hidden-name.txt",
			],
		);
		let mut ids = HashMap::new();
		let file = |name| (name, FileKind::File, 1, T, None, None, None);
		for round in [&open[..], &own[..]] {
			fixture
				.index(
					&root,
					&round.iter().map(|name| file(*name)).collect::<Vec<_>>(),
				)
				.await;
			let store = index.store_for(&root).await.expect("store");
			for name in round {
				let uuid = store.db().resolve_path(name).await.expect("lookup");
				let uuid = uuid.expect("recorded");
				map_entry(&context, &root.join(name), EntryKind::File, uuid).await;
				ids.insert(*name, uuid);
			}
			drop(store);

			for database in [false, true] {
				let whole = match database {
					true => ByteRangeRequest::FetchDatabase { source_id },
					false => ByteRangeRequest::FetchSnapshot { source_id },
				};
				let (header, bytes) = artifact(&handler, node, whole).await;
				let case = format!("database: {database}, {round:?}");
				assert_eq!(header.0, bytes.len() as u64, "{case}");
				assert_eq!(header.2, *blake3::hash(&bytes).as_bytes(), "{case}");
				if !database {
					assert_eq!(header.1, listed(&handler).await, "{case}");
				}

				// What is left is read the way a replica reads it.
				let got = fixture.other.join("received");
				std::fs::write(&got, &bytes).expect("written");
				let text = match database {
					true => bytes.clone(),
					false => zstd::decode_all(bytes.as_slice()).expect("decoded"),
				};
				for name in ["Old.sdlibrary", "library-file", "hidden-name"] {
					let held = text.windows(name.len()).any(|at| at == name.as_bytes());
					assert!(!held, "{case}: {name}");
				}
				if database {
					let db = sd_store::SourceManager::open_file_read_only(&got)
						.await
						.expect("opens");
					for name in open {
						let found = db.resolve_path(name).await.expect("lookup");
						assert_eq!(found, Some(ids[name]), "{case}: {name}");
					}
					db.pool().close().await;
				} else {
					let (arena, _) = Arena::load_snapshot(&got).expect("loads").expect("whole");
					for name in open {
						let found = arena.get_entry_uuid(&root.join(name));
						assert_eq!(found, Some(ids[name]), "{case}: {name}");
					}
				}

				let offset = header.0 / 2;
				let rest = match database {
					true => ByteRangeRequest::FetchDatabaseFrom { source_id, offset },
					false => ByteRangeRequest::FetchSnapshotFrom { source_id, offset },
				};
				let (resumed, tail) = artifact(&handler, node, rest).await;
				assert_eq!(resumed, header, "{case}");
				assert_eq!(tail, bytes[offset as usize..], "{case}");
			}
		}

		// This device still has all of it.
		let store = index.store_for(&root).await.expect("store");
		for name in own {
			let found = store.db().resolve_path(name).await.expect("lookup");
			assert_eq!(found, Some(ids[name]), "{name}");
		}
	}

	/// A database export of a source that is itself one of Spacedrive's own
	/// folders leaves out what is directly in it too, and keeps its workspaces.
	#[tokio::test]
	async fn an_export_of_an_own_folder_keeps_only_its_workspaces() {
		use crate::ops::files::fixture::{Fixture, T};

		let fixture = Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let (handler, node) = paired_handler(&context).await;
		let library = fixture.source.with_file_name("Old.sdlibrary");
		std::fs::create_dir(&library).expect("folder");

		let own = ["toplevel-name.db", "deep/inner-name.txt"];
		let cases = [
			(library, None),
			(context.data_dir.clone(), Some("spaces/one/kept-note.md")),
		];
		for (folder, kept) in cases {
			let source_id = index
				.register_source_in(Some(fixture.library.id()), &folder, None)
				.await
				.expect("registered");
			let root = index.source_root(source_id).expect("root");
			let names: Vec<&str> = own.into_iter().chain(kept).collect();
			let entries: Vec<_> = names
				.iter()
				.map(|name| (*name, FileKind::File, 1, T, None, None, None))
				.collect();
			fixture.index(&root, &entries).await;

			let whole = ByteRangeRequest::FetchDatabase { source_id };
			let (_, bytes) = artifact(&handler, node, whole).await;
			for name in ["toplevel-name", "inner-name"] {
				let held = bytes.windows(name.len()).any(|at| at == name.as_bytes());
				assert!(!held, "{}: {name}", folder.display());
			}
			let got = fixture.other.join("received");
			std::fs::write(&got, &bytes).expect("written");
			let db = sd_store::SourceManager::open_file_read_only(&got)
				.await
				.expect("opens");
			let store = index.store_for(&root).await.expect("store");
			for name in &names {
				let here = store.db().resolve_path(name).await.expect("lookup");
				assert!(here.is_some(), "this device still has {name}");
				let sent = db.resolve_path(name).await.expect("lookup");
				assert_eq!(sent, here.filter(|_| kept == Some(*name)), "{name}");
			}
			db.pool().close().await;
		}
	}

	/// Index files of a source inside a drive hold its entries and nothing
	/// else of the drive: no name, record, total or origin of a copied file.
	/// Sources inside it are part of it, and one over the whole drive still
	/// gets all of it.
	#[tokio::test]
	async fn index_files_of_a_nested_source_hold_nothing_outside_it() {
		use crate::ops::files::fixture::{Fixture, T};
		use crate::ops::indexing::{sources::VolumeAnchor, state::EntryKind, Arena};
		use crate::volume::spelling::index_spelling;
		use sd_store::{provenance::ProvenanceRow, space::SpaceRow};

		let fixture = Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let (handler, node) = paired_handler(&context).await;

		let drive = index_spelling(&fixture.source.with_file_name("drive")).into_owned();
		let (inner, deeper) = (
			drive.join("projects/inner"),
			drive.join("projects/inner/deeper"),
		);
		std::fs::create_dir_all(&deeper).expect("folders");
		let anchor = VolumeAnchor {
			uuid: Uuid::now_v7(),
			mount_point: drive.clone(),
		};
		let mut sources = Vec::new();
		for root in [&drive, &inner, &deeper] {
			let id = index
				.register_source_in(Some(fixture.library.id()), root, Some(anchor.clone()))
				.await
				.expect("registered");
			sources.push(id);
		}
		let [whole, nested, innermost] = sources[..] else {
			unreachable!()
		};

		// Siblings of the source and of a folder above it, one whose name
		// starts like the source's.
		let outside = [
			"Elsewhere entirely/tax-return.pdf",
			"projects/sibling-plan.txt",
			"projects/inner-lookalike/other-note.txt",
		];
		for name in outside {
			map_entry(&context, &drive.join(name), EntryKind::File, Uuid::now_v7()).await;
		}
		let file = |name| (name, FileKind::File, 1, T, None, None, None);
		fixture
			.index(
				&inner,
				&[
					file("docs/a.txt"),
					(
						"docs/shortcut",
						FileKind::Symlink,
						1,
						T,
						None,
						None,
						Some("../../sibling-target.txt"),
					),
					file("deeper/b.txt"),
				],
			)
			.await;
		fixture.index(&deeper, &[file("b.txt")]).await;

		let store = index.store_for(&inner).await.expect("store");
		let mut ids = HashMap::new();
		for name in ["docs/a.txt", "deeper/b.txt"] {
			let uuid = store.db().resolve_path(name).await.expect("lookup");
			let uuid = uuid.expect("recorded");
			map_entry(&context, &inner.join(name), EntryKind::File, uuid).await;
			ids.insert(name, uuid);
		}
		let (space, me) = (Uuid::now_v7(), Uuid::now_v7());
		let at = "2026-11-27T00:00:00Z".to_string();
		store
			.db()
			.put_space(&SpaceRow {
				uuid: space,
				name: "Docs".into(),
				kind: "folder".into(),
				root: "docs".into(),
				content_indexing: true,
				versioning: false,
				protected: "[]".into(),
				authority_epoch: 0,
				retention_days: 30,
				origin: "user".into(),
				visibility: "visible".into(),
				created_at: at.clone(),
				deleted: false,
				updated_hlc: "0001".into(),
				origin_device: me,
			})
			.await
			.expect("space");
		store
			.db()
			.put_provenance(&ProvenanceRow {
				uuid: Uuid::now_v7(),
				space_uuid: space,
				path: "a.txt".into(),
				content_hash: "x".into(),
				size: 1,
				kind: "copy_in".into(),
				from_path: "/somewhere/Borrowed from there/passport-scan.pdf".into(),
				from_device: me,
				from_size: 1,
				from_modified_ns: Some(1),
				from_inode: Some(77),
				copied_at: at,
				actor_id: me,
				actor_label: None,
				consent: "user".into(),
				event_seq: None,
				undo_id: None,
				state: "kept".into(),
				updated_hlc: "0001".into(),
				origin_device: me,
			})
			.await
			.expect("provenance");
		drop(store);
		// Totals of the drive, as a walk of it would have left them.
		index.resolve_index(&drive).write().await.stats.files = 987_654;

		let private = [
			"Elsewhere entirely",
			"tax-return",
			"sibling-plan",
			"inner-lookalike",
			"other-note",
			"sibling-target",
			"Borrowed from there",
			"passport-scan",
		];
		let holds =
			|bytes: &[u8], text: &str| bytes.windows(text.len()).any(|at| at == text.as_bytes());
		let received = |bytes: &[u8]| {
			let got = fixture.other.join("received.snapshot");
			std::fs::write(&got, bytes).expect("written");
			Arena::load_snapshot(&got).expect("loads").expect("whole").0
		};
		let inside = ["docs/a.txt", "deeper/b.txt"];

		let mut sent = HashMap::new();
		for (source, database) in [(nested, false), (nested, true), (innermost, false)] {
			let request = match database {
				true => ByteRangeRequest::FetchDatabase { source_id: source },
				false => ByteRangeRequest::FetchSnapshot { source_id: source },
			};
			let (header, bytes) = artifact(&handler, node, request).await;
			let case = format!("database: {database}, innermost: {}", source == innermost);
			assert_eq!(header.2, *blake3::hash(&bytes).as_bytes(), "{case}");
			let text = match database {
				true => bytes.clone(),
				false => zstd::decode_all(bytes.as_slice()).expect("decoded"),
			};
			for name in private {
				assert!(!holds(&text, name), "{case}: {name}");
			}
			sent.insert((source, database), (header, bytes));
		}

		// What a receiver makes of the nested source's two files.
		let arena = received(&sent[&(nested, false)].1);
		for name in inside {
			assert_eq!(
				arena.get_entry_uuid(&inner.join(name)),
				Some(ids[name]),
				"{name}"
			);
		}
		for above in inner.ancestors().skip(1) {
			assert_eq!(arena.get_entry_uuid(&above.to_path_buf()), None);
		}
		// The drive's root down to the source, then `docs`, `a.txt`,
		// `deeper` and `b.txt`.
		assert_eq!(
			arena.get_stats().total_entries,
			inner.ancestors().count() + 4
		);
		assert_eq!((arena.stats.files, arena.stats.bytes), (2, 2));
		assert_eq!(arena.subtree_file_count(&drive), Some(2));

		let got = fixture.other.join("received.db");
		std::fs::write(&got, &sent[&(nested, true)].1).expect("written");
		let db = sd_store::SourceManager::open_file_read_only(&got)
			.await
			.expect("opens");
		for name in inside {
			assert_eq!(
				db.resolve_path(name).await.expect("lookup"),
				Some(ids[name]),
				"{name}"
			);
		}
		let origin: (String, Option<i64>, Option<i64>) =
			sqlx::query_as("SELECT from_path, from_inode, from_modified_ns FROM space_provenance")
				.fetch_one(db.pool())
				.await
				.expect("the copy is still recorded");
		assert_eq!(origin, (String::new(), None, None));
		db.pool().close().await;

		let innermost_arena = received(&sent[&(innermost, false)].1);
		assert_eq!(
			innermost_arena.get_entry_uuid(&inner.join("deeper/b.txt")),
			Some(ids["deeper/b.txt"])
		);
		assert!(!innermost_arena.has_entry(&inner.join("docs")));

		// The listing names the export's generation and counts the source's
		// records, not the drive's.
		let listed = listing(&handler, node).await;
		let listed = listed
			.iter()
			.find(|source| source.id == nested)
			.expect("listed");
		assert!(listed.nested);
		assert_eq!(listed.generation, sent[&(nested, true)].0 .1);
		let store = index.store_for(&inner).await.expect("store");
		let counts = store.counts().await.expect("counts");
		assert_eq!(
			(listed.entry_count, listed.total_bytes),
			(Some(counts.records), Some(counts.bytes))
		);

		// The source over the whole drive still has all of it.
		let request = ByteRangeRequest::FetchSnapshot { source_id: whole };
		let (_, bytes) = artifact(&handler, node, request).await;
		let arena = received(&bytes);
		for name in outside {
			assert!(arena.has_entry(&drive.join(name)), "{name}");
		}

		// Each source's transfer resumes, whatever was fetched since.
		for ((source, database), (header, bytes)) in &sent {
			let offset = header.0 / 2;
			let (source_id, database) = (*source, *database);
			let rest = match database {
				true => ByteRangeRequest::FetchDatabaseFrom { source_id, offset },
				false => ByteRangeRequest::FetchSnapshotFrom { source_id, offset },
			};
			let (resumed, tail) = artifact(&handler, node, rest).await;
			assert_eq!(resumed, *header);
			assert_eq!(tail, bytes[offset as usize..]);
		}

		// This device still has all of it.
		let rows = store
			.db()
			.provenance(space, &Default::default())
			.await
			.expect("rows");
		assert!(rows[0].from_path.ends_with("passport-scan.pdf"));
		let map = index.resolve_index(&drive);
		for name in outside {
			assert!(map.read().await.has_entry(&drive.join(name)), "{name}");
		}
	}

	/// An export an earlier run left behind is removed, and an export leaves
	/// none.
	#[tokio::test]
	async fn no_export_is_left_on_disk() {
		let fixture = crate::ops::files::fixture::Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let (handler, node) = paired_handler(&context).await;
		let source_id = index.source_id_for(&fixture.source).expect("source");
		index.store_for(&fixture.source).await.expect("store");
		let folder = index.source_dirs().expect("layout").source_dir(source_id);
		std::fs::create_dir_all(&folder).expect("folder");
		let left = [
			folder.join("export-0190.db"),
			folder.join("export-0190.db-journal"),
		];
		let in_use = folder.join(format!("export-{}-1.db", export_run()));
		for path in left.iter().chain([&in_use]) {
			std::fs::write(path, "left").expect("file");
		}

		let request = ByteRangeRequest::FetchDatabase { source_id };
		artifact(&handler, node, request).await;
		for path in &left {
			assert!(!path.exists(), "{}", path.display());
		}
		let exports: Vec<_> = std::fs::read_dir(&folder)
			.expect("listing")
			.flatten()
			.map(|entry| entry.path())
			.filter(|path| path.to_string_lossy().contains("export-"))
			.collect();
		assert_eq!(exports, [in_use]);
	}

	/// The sources a paired device is told about.
	async fn listing(
		handler: &ByteRangeProtocolHandler,
		node: EndpointId,
	) -> Vec<RemoteSourceInfo> {
		use crate::service::network::protocol::ProtocolHandler;
		let mut frame = Vec::new();
		write_frame(&mut frame, &ByteRangeRequest::ListSources)
			.await
			.expect("request");
		let (send, mut answer) = tokio::io::duplex(1024 * 1024);
		let recv = Box::new(std::io::Cursor::new(frame));
		let serve = handler.handle_stream(Box::new(send), recv, node);
		let read = async {
			match read_frame(&mut answer).await.expect("listing") {
				ByteRangeResponse::Sources(sources) => sources,
				other => panic!("expected sources, got {other:?}"),
			}
		};
		tokio::join!(serve, read).1
	}

	/// Only tiles of regular files are served, and only when they were made
	/// from the file that is there now.
	#[cfg(unix)]
	#[tokio::test]
	async fn sidecars_follow_the_regular_file_at_their_path() {
		use crate::ops::files::fixture::{Fixture, T};
		use crate::ops::indexing::state::EntryKind;
		use crate::service::thumbs::{GenerationOutcome, ThumbnailGenerationMode};
		use std::os::unix::fs::symlink;

		let fixture = Fixture::new().await;
		let context = fixture.core.context.clone();
		let index = context.volume_index();
		let root = &fixture.source;
		let source_id = index.source_id_for(root).expect("source");
		let (handler, node) = paired_handler(&context).await;

		let image = |path: &Path, side: u32| {
			std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
			image::RgbaImage::new(side, side).save(path).expect("image");
		};
		let bake = |name: &'static str| {
			let (thumbs, path) = (context.thumbs.clone(), root.join(name));
			async move {
				let made = thumbs
					.generate_one(&path, ThumbnailGenerationMode::Force)
					.await;
				assert_eq!(made, GenerationOutcome::Generated, "{name}");
			}
		};
		let store = index.store_for(root).await.expect("store");
		let recorded = |name: &'static str| {
			let store = store.clone();
			async move {
				let uuid = store.db().resolve_path(name).await.expect("lookup");
				uuid.expect("recorded")
			}
		};

		let own = context.data_dir.join("own");
		image(&own.join("b.png"), 4);
		for name in ["a.png", "unrecorded.png", "z.png"] {
			image(&root.join(name), 4);
		}
		for name in ["link.png", "unrecorded link.png", "replaced.png"] {
			symlink(own.join("b.png"), root.join(name)).expect("link");
		}
		symlink(&own, root.join("folder")).expect("link");

		// The two unrecorded entries are only in the drive's map.
		let file = |name| (name, FileKind::File, 1, T, None, None, None);
		let link = |name| (name, FileKind::Symlink, 1, T, None, None, Some("own"));
		let entries = [
			file("a.png"),
			link("link.png"),
			link("replaced.png"),
			file("folder/b.png"),
			file("z.png"),
		];
		fixture.index(root, &entries).await;
		let mut ids = HashMap::new();
		for (name, kind) in [
			("a.png", EntryKind::File),
			("link.png", EntryKind::Symlink),
			("unrecorded link.png", EntryKind::Symlink),
			("unrecorded.png", EntryKind::File),
			("replaced.png", EntryKind::Symlink),
			("folder/b.png", EntryKind::File),
			("z.png", EntryKind::File),
		] {
			let uuid = match name.starts_with("unrecorded") {
				true => Uuid::now_v7(),
				false => recorded(name).await,
			};
			map_entry(&context, &root.join(name), kind, uuid).await;
			ids.insert(name, uuid);
			if name == "z.png" {
				// More rows with no file left than one lookup takes.
				let file = crate::infra::source_dirs::SourceDirs::under_data_dir(&context.data_dir)
					.expect("dirs")
					.sidecars_file(source_id);
				let tiles = context.thumbs.sidecar_store(&file).await.expect("tiles");
				let tile = tiles.read(ids["a.png"]).await.expect("read").expect("held");
				let gone = (0..MAX_UNRECORDED + 100).map(|_| (Uuid::now_v7(), tile.clone()));
				tiles.record(gone.collect()).await.expect("recorded");
			}
			bake(name).await;
		}

		let serves = |names: &'static [&'static str], when: &'static str| {
			let expected: Vec<Uuid> = names.iter().map(|name| ids[name]).collect();
			let handler = &handler;
			async move {
				for limit in [1, 2, MAX_SIDECAR_PAGE] {
					let got = fetched_sidecars(handler, node, source_id, limit).await;
					assert_eq!(got, expected, "{when}, pages of {limit}");
				}
			}
		};
		let ordinary = &["a.png", "unrecorded.png", "z.png"];
		serves(ordinary, "links in place").await;

		// The links go and their records stay.
		for name in ["link.png", "unrecorded link.png", "replaced.png", "folder"] {
			std::fs::remove_file(root.join(name)).expect("removed");
		}
		assert_eq!(recorded("link.png").await, ids["link.png"]);
		serves(ordinary, "links removed").await;

		// Regular files take their places. The records keep their ids, so the
		// old tiles are still filed under them.
		image(&root.join("replaced.png"), 64);
		image(&root.join("folder/b.png"), 64);
		let mut replaced = file("replaced.png");
		replaced.2 = 2;
		fixture.index(root, &[replaced]).await;
		assert_eq!(recorded("replaced.png").await, ids["replaced.png"]);
		let path = root.join("replaced.png");
		map_entry(&context, &path, EntryKind::File, ids["replaced.png"]).await;
		serves(ordinary, "links replaced").await;

		// Their own tiles are served once made.
		bake("replaced.png").await;
		bake("folder/b.png").await;
		serves(
			&[
				"a.png",
				"unrecorded.png",
				"z.png",
				"replaced.png",
				"folder/b.png",
			],
			"tiles remade",
		)
		.await;
	}

	/// A peer built before the header carried artifact identity sends only a
	/// length. Its frames must keep decoding, with the identity fields
	/// reading as absent rather than the frame failing.
	#[test]
	fn an_old_snapshot_header_still_decodes() {
		#[allow(dead_code)]
		#[derive(Serialize)]
		enum LegacyResponse {
			Stat {
				size: u64,
				modified_secs: Option<u64>,
			},
			ReadHeader {
				len: u64,
			},
			Sources(Vec<RemoteSourceInfo>),
			DeviceSummary(RemoteDeviceSummary),
			SnapshotHeader {
				len: u64,
			},
			Error(String),
		}

		let bytes =
			rmp_serde::to_vec(&LegacyResponse::SnapshotHeader { len: 9 }).expect("serialize");
		let decoded: ByteRangeResponse = rmp_serde::from_slice(&bytes).expect("deserialize");
		match decoded {
			ByteRangeResponse::SnapshotHeader {
				len,
				generation,
				checksum,
			} => {
				assert_eq!(len, 9);
				assert_eq!(generation, 0, "an absent generation reads as zero");
				assert_eq!(checksum, [0u8; 32], "an absent checksum reads as zero");
			}
			other => panic!("decoded to the wrong variant: {other:?}"),
		}
	}

	#[test]
	fn a_revision_generation_follows_the_store_and_its_count() {
		let revision = sd_store::Revision {
			store_id: Uuid::now_v7(),
			value: 7,
		};
		let generation = revision_generation(revision);
		assert_eq!(generation, revision_generation(revision));
		assert_ne!(
			generation,
			revision_generation(sd_store::Revision {
				value: 8,
				..revision
			})
		);
		assert_ne!(
			generation,
			revision_generation(sd_store::Revision {
				store_id: Uuid::now_v7(),
				..revision
			}),
			"a recreated store never matches its predecessor"
		);
		assert_ne!(revision_generation(sd_store::Revision::UNTRACKED), 0);
	}

	fn volume(name: &str, visible: bool, mounted: bool) -> Volume {
		let mut volume = Volume::new(
			Uuid::now_v7(),
			VolumeFingerprint(format!("fingerprint-{name}")),
			name.to_string(),
			PathBuf::from(format!("/mnt/{name}")),
		);
		volume.is_user_visible = visible;
		volume.is_mounted = mounted;
		volume
	}

	/// A device describes the volumes it shows a person, under the ids its
	/// sources anchor to, with its hardware alongside.
	#[test]
	fn facts_describe_what_the_device_shows() {
		let mut config = DeviceConfig::new("titan".to_string(), "Linux".to_string());
		config.cpu_model = Some("AMD EPYC 4464P".to_string());
		config.memory_total_bytes = Some(128 << 30);

		let shown = volume("pool", true, true);
		let mut vault = volume("vault", true, false);
		vault.is_tracked = true;
		vault.locked = true;
		let facts = RemoteDeviceFacts::describe(
			&config,
			&[
				shown.clone(),
				vault.clone(),
				volume("boot", false, true),
				volume("usb", true, false),
			],
		);

		assert_eq!(
			facts.volumes.iter().map(|v| v.id).collect::<Vec<_>>(),
			vec![shown.id, vault.id],
			"hidden and untracked unmounted volumes stay out; a tracked locked one travels"
		);
		assert_eq!(facts.volumes[0].state, VolumeState::Mounted);
		assert_eq!(facts.volumes[1].state, VolumeState::Locked);
		assert_eq!(facts.hardware.cpu_model.as_deref(), Some("AMD EPYC 4464P"));
		assert_eq!(facts.hardware.memory_total_bytes, Some(128 << 30));
	}

	/// A published volume lists on a peer as its owner's, classified the way
	/// the owner classified it, and mounted only while the owner is reachable.
	#[test]
	fn a_published_volume_lists_as_its_owners() {
		let mut original = volume("pool", true, true);
		original.display_name = Some("jamie-nas".to_string());
		original.volume_type = VolumeType::External;
		original.disk_type = DiskType::HDD;
		original.file_system = FileSystem::ZFS;
		original.total_capacity = 40 << 40;
		original.available_space = 4 << 40;

		let owner = Uuid::now_v7();
		let observed_at = DateTime::from_timestamp(1_789_700_000, 0).expect("time");
		let listed = RemoteVolumeInfo::from(&original).to_volume(owner, false, observed_at);

		assert_eq!(listed.id, original.id, "the anchor id survives the trip");
		assert_eq!(listed.device_id, owner);
		assert_eq!(listed.display_name.as_deref(), Some("jamie-nas"));
		assert_eq!(listed.volume_type, VolumeType::External);
		assert_eq!(listed.disk_type, DiskType::HDD);
		assert_eq!(listed.file_system, FileSystem::ZFS);
		assert_eq!(
			(listed.total_capacity, listed.available_space),
			(40 << 40, 4 << 40)
		);
		assert!(
			!listed.is_mounted,
			"an unreachable owner's volume is not mounted here"
		);
		assert_eq!(listed.last_seen_at, observed_at);
	}

	/// A locked volume reads as locked on its peer while the owner is
	/// reachable, as it does on the owner, so a replica over it says the key
	/// is not loaded instead of looking like a drive that stopped updating.
	/// Facts from a build that published only mounted volumes, and so carry
	/// no state, still read as mounted.
	#[test]
	fn a_volumes_state_reaches_its_peer() {
		let mut original = volume("vault", true, false);
		original.is_tracked = true;
		original.locked = true;
		let info = RemoteVolumeInfo::from(&original);
		assert_eq!(info.state, VolumeState::Locked);

		let encoded = rmp_serde::to_vec(&info).expect("encode");
		let decoded: RemoteVolumeInfo = rmp_serde::from_slice(&encoded).expect("decode");
		assert_eq!(decoded, info);

		let owner = Uuid::now_v7();
		let reachable = decoded.to_volume(owner, true, Utc::now());
		assert_eq!(reachable.state(), VolumeState::Locked);
		assert!(reachable.is_tracked);
		let away = decoded.to_volume(owner, false, Utc::now());
		assert!(
			!away.is_mounted && away.locked,
			"an unreachable owner's locked volume keeps the state it last reported"
		);

		#[derive(Serialize)]
		struct LegacyVolumeInfo {
			id: Uuid,
			fingerprint: String,
			name: String,
			display_name: Option<String>,
			mount_point: PathBuf,
			volume_type: String,
			disk_type: String,
			file_system: String,
			total_capacity: u64,
			available_space: u64,
			is_read_only: bool,
			is_tracked: bool,
			read_speed_mbps: Option<u64>,
			write_speed_mbps: Option<u64>,
		}
		let bytes = rmp_serde::to_vec(&LegacyVolumeInfo {
			id: Uuid::now_v7(),
			fingerprint: "fingerprint-pool".to_string(),
			name: "pool".to_string(),
			display_name: None,
			mount_point: PathBuf::from("/mnt/pool"),
			volume_type: "External".to_string(),
			disk_type: "HDD".to_string(),
			file_system: "ZFS".to_string(),
			total_capacity: 1,
			available_space: 1,
			is_read_only: false,
			is_tracked: true,
			read_speed_mbps: None,
			write_speed_mbps: None,
		})
		.expect("encode");
		let old_build: RemoteVolumeInfo = rmp_serde::from_slice(&bytes).expect("decode");
		assert_eq!(old_build.state, VolumeState::Mounted);
		assert!(old_build.to_volume(owner, true, Utc::now()).is_mounted);
	}

	/// A resumed artifact request answers with the whole file's identity and
	/// only the bytes from the offset, so a receiver appending to a partial
	/// copy validates against the same header a fresh fetch would. An offset
	/// past the end is refused rather than served as an empty success.
	#[tokio::test]
	async fn a_resumed_artifact_serves_its_tail_behind_a_whole_file_header() {
		let dir = tempfile::tempdir().expect("dir");
		let path = dir.path().join("artifact");
		let bytes: Vec<u8> = (0..600_000u32).map(|i| (i % 253) as u8).collect();
		std::fs::write(&path, &bytes).expect("write");
		let checksum = *blake3::hash(&bytes).as_bytes();

		let mut wire = Vec::new();
		let file = tokio::fs::File::open(&path).await.expect("open");
		serve_file_with_identity(&mut wire, file, Some(5), false, 400_000)
			.await
			.expect("serve");
		let mut reader = wire.as_slice();
		match read_frame(&mut reader).await.expect("header") {
			ByteRangeResponse::SnapshotHeader {
				len,
				generation,
				checksum: declared,
			} => {
				assert_eq!(len, bytes.len() as u64, "the header names the whole file");
				assert_eq!(generation, 5);
				assert_eq!(declared, checksum);
			}
			other => panic!("unexpected header: {other:?}"),
		}
		assert_eq!(reader, &bytes[400_000..], "only the tail follows");

		let mut refused = Vec::new();
		let file = tokio::fs::File::open(&path).await.expect("open");
		serve_file_with_identity(&mut refused, file, None, true, 600_001)
			.await
			.expect("answered");
		assert!(matches!(
			read_frame(&mut refused.as_slice()).await.expect("frame"),
			ByteRangeResponse::Error(_)
		));
	}

	/// A peer's path opens beneath the source that holds it: files and
	/// directories under the root and the root itself serve, while a symlink
	/// inside the source pointing outside it is refused instead of read
	/// through.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_symlink_out_of_an_attached_source_is_refused() {
		let dir = tempfile::tempdir().expect("dir");
		let root = dir.path().join("source");
		std::fs::create_dir_all(root.join("photos")).expect("mkdir");
		std::fs::write(root.join("photos/a.jpg"), b"photo").expect("write");
		std::fs::write(dir.path().join("secret"), b"secret").expect("write");
		std::os::unix::fs::symlink(dir.path().join("secret"), root.join("photos/leak"))
			.expect("symlink");
		let roots = || vec![dir.path().join("elsewhere"), root.clone()];
		let open = |path: PathBuf| async move {
			let (root, relative) = locate(roots(), &path)?;
			let none = Protected::none();
			open_checked(&none, &root, &relative)
				.map(|opened| tokio::fs::File::from_std(opened.file))
				.map_err(|err| err.to_string())
		};

		let mut photo = open(root.join("photos/a.jpg")).await.expect("photo");
		let mut text = String::new();
		photo.read_to_string(&mut text).await.expect("read");
		assert_eq!(text, "photo");
		assert!(open(root.join("photos"))
			.await
			.expect("dir")
			.metadata()
			.await
			.unwrap()
			.is_dir());
		assert!(open(root.clone())
			.await
			.expect("root")
			.metadata()
			.await
			.unwrap()
			.is_dir());

		let leak = open(root.join("photos/leak")).await.unwrap_err();
		assert!(leak.contains("outside"), "{leak}");
		assert!(open(dir.path().join("secret")).await.is_err());
		assert!(open(root.join("photos/../../secret")).await.is_err());
	}

	/// Facts cross the frame codec intact, and a classification this build
	/// does not know arrives as unknown instead of failing the response.
	#[tokio::test]
	async fn device_facts_survive_the_frame_codec() {
		let mut info = RemoteVolumeInfo::from(&volume("pool", true, true));
		info.volume_type = "Holographic".to_string();
		let facts = RemoteDeviceFacts {
			hardware: RemoteHardware::default(),
			volumes: vec![info],
		};

		let mut wire = Vec::new();
		write_frame(&mut wire, &ByteRangeResponse::DeviceFacts(facts.clone()))
			.await
			.expect("encode");
		match read_frame(&mut wire.as_slice()).await.expect("decode") {
			ByteRangeResponse::DeviceFacts(received) => {
				assert_eq!(received, facts);
				let listed = received.volumes[0].to_volume(Uuid::now_v7(), true, Utc::now());
				assert_eq!(listed.volume_type, VolumeType::Unknown);
			}
			other => panic!("decoded to the wrong variant: {other:?}"),
		}
	}
}
