//! Core integration tests runner
//!
//! Single source of truth for all sd-core integration tests. This module defines
//! which tests should run when testing the core, used both by CI and local development.

use anyhow::{Context, Result};
use owo_colors::OwoColorize;
use std::process::Command;
use std::time::Instant;

/// Test suite definition with name and specific test arguments
#[derive(Debug, Clone)]
pub struct TestSuite {
	pub name: &'static str,
	/// The crate the suite lives in: `sd-core` unless a suite says otherwise.
	pub package: &'static str,
	/// Specific args that go between the common prefix and suffix
	pub test_args: &'static [&'static str],
	/// Cargo features the suite's build turns on, or `None` for the default
	/// set.
	pub features: Option<&'static str>,
	/// Which CI job runs it.
	pub group: Group,
}

/// The CI job a suite belongs to. Each group gets its own runner, and the
/// acceptance group two (see `Selection::Acceptance`), so the split is
/// about wall time: the integration group runs in about 10 minutes since
/// #3149, the job's cap in `core_tests.yml` is 90, and the pull request
/// loop wants it under 15, so a suite that takes seconds goes there and
/// anything that needs its own build (a feature flag, a kernel module) or
/// adds minutes goes in another group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
	/// The `--lib` suite
	Unit,
	/// The original `--test` suites
	Integration,
	/// The acceptance-matrix suites (docs/core/acceptance/)
	Acceptance,
	/// Acceptance suites that run on GitHub's hosted image instead of a
	/// Blacksmith runner, in the `zfs` job of `core_tests.yml`
	Hosted,
}

impl TestSuite {
	/// Build complete cargo test command arguments
	pub fn build_args(&self) -> Vec<&str> {
		let mut args = vec!["test", "-p", self.package];
		if let Some(features) = self.features {
			args.extend_from_slice(&["--features", features]);
		}
		args.extend_from_slice(self.test_args);
		args.extend_from_slice(&["--", "--test-threads=1", "--nocapture"]);
		args
	}
}

/// A suite in the `sd-core` crate, which is where most of them live.
const fn core(name: &'static str, test_args: &'static [&'static str]) -> TestSuite {
	TestSuite {
		name,
		package: "sd-core",
		test_args,
		features: None,
		group: Group::Integration,
	}
}

/// A suite in the acceptance group.
const fn acceptance(
	package: &'static str,
	name: &'static str,
	test_args: &'static [&'static str],
) -> TestSuite {
	TestSuite {
		name,
		package,
		test_args,
		features: None,
		group: Group::Acceptance,
	}
}

/// All core integration tests that should run in CI and locally
///
/// This is the single source of truth for which tests to run.
/// Add or remove tests here and they'll automatically apply to both
/// CI workflows and local test scripts.
pub const CORE_TESTS: &[TestSuite] = &[
	TestSuite {
		name: "All core unit tests",
		package: "sd-core",
		test_args: &["--lib"],
		features: None,
		group: Group::Unit,
	},
	// The daemon protocol and the client built on it: the port and data
	// directory rules, method names, and the broker against a mock daemon.
	// Neither builds sd-core.
	TestSuite {
		name: "Protocol types tests",
		package: "sd-core-types",
		test_args: &[],
		features: None,
		group: Group::Unit,
	},
	TestSuite {
		name: "Client crate tests",
		package: "sd-client",
		test_args: &[],
		features: None,
		group: Group::Unit,
	},
	// What the supervisor writes to the log. Its parity suite is left out
	// because it depends on wall-clock timing.
	TestSuite {
		name: "Supervisor log tests",
		package: "sd-supervisor",
		test_args: &["--lib", "--test", "start_log"],
		features: None,
		group: Group::Unit,
	},
	core(
		"Database migration test",
		&["--test", "database_migration_test"],
	),
	core("Library test", &["--test", "library_test"]),
	// A test build writes only to volumes its test supplied.
	core(
		"Volume write guard test",
		&["--test", "volume_write_guard_test"],
	),
	// The RPC server's trust boundary: what it logs and whom it answers.
	core("RPC security test", &["--test", "rpc_security_test"]),
	// What a paired device may call over remote ops.
	core("Peer policy test", &["--test", "peer_policy_test"]),
	// Paths while a paired device has this device's slug.
	core(
		"Device slug collision test",
		&["--test", "device_slug_collision_test"],
	),
	// A registered client's credential and the folder consent it needs.
	core("Client auth test", &["--test", "client_auth_test"]),
	core("Client consent test", &["--test", "client_consent_test"]),
	// The native app's copies of the wire types it uses, against core's.
	core("Native wire test", &["--test", "native_wire_test"]),
	core("Bindings test", &["--test", "bindings_test"]),
	// The published binding protocol: schemas, examples and the example client.
	core(
		"Binding protocol test",
		&["--test", "binding_protocol_test"],
	),
	core("Indexing rules test", &["--test", "indexing_rules_test"]),
	core("Watcher test", &["--test", "watcher_test"]),
	core("File move test", &["--test", "file_move_test"]),
	core(
		"Volume detection test",
		&["--test", "volume_detection_test"],
	),
	core("Volume tracking test", &["--test", "volume_tracking_test"]),
	// The backup store against its in-memory bucket. Seconds to run and no
	// sd-core build.
	TestSuite {
		name: "Backup crate tests",
		package: "sd-backup",
		test_args: &[],
		features: None,
		group: Group::Integration,
	},
	// The Spacedrive Cloud client against its in-process mock server. No
	// real Cloud endpoint and no sd-core build.
	TestSuite {
		name: "Backup cloud crate tests",
		package: "sd-backup-cloud",
		test_args: &[],
		features: None,
		group: Group::Integration,
	},
	core(
		"Backup cloud ops test",
		&["--test", "backup_cloud_mock_test"],
	),
	core(
		"Typescript bridge test",
		&["--test", "typescript_bridge_test"],
	),
	core(
		"Typescript search bridge test",
		&["--test", "typescript_search_bridge_test"],
	),
	core(
		"Normalized cache fixtures test",
		&["--test", "normalized_cache_fixtures_test"],
	),
	core("Device pairing test", &["--test", "device_pairing_test"]),
	core(
		"Device persistence test",
		&["--test", "device_persistence_test"],
	),
	core("Proxy pairing test", &["--test", "proxy_pairing_test"]),
	// Pairs through an iroh relay the suite runs in-process, so the relay
	// path is covered without the public relays.
	core(
		"Relay only pairing test",
		&["--test", "relay_only_pairing_test"],
	),
	core("File copy pull test", &["--test", "file_copy_pull_test"]),
	core("File transfer test", &["--test", "file_transfer_test"]),
	core(
		"File transfer with restart test",
		&["--test", "file_transfer_with_restart_test"],
	),
	core(
		"Cross device copy test",
		&["--test", "cross_device_copy_test"],
	),
	core("Sync setup test", &["--test", "sync_setup_test"]),
	core("Sync backfill test", &["--test", "sync_backfill_test"]),
	core("Sync catch-up test", &["--test", "sync_catchup_test"]),
	core("Library join test", &["--test", "library_join_test"]),
	core("Dedupe own hash test", &["--test", "dedupe_own_hash_test"]),
	core("Event system test", &["--test", "event_system_test"]),
	core("Event filtering test", &["--test", "event_filtering_test"]),
	core(
		"Job registration test",
		&["--test", "job_registration_test"],
	),
	// A walk running when the core shuts down is paused, not run out.
	core("Job shutdown test", &["--test", "job_shutdown_test"]),
	// A folder moved into its own parent, under each name of this device. In
	// a process of its own, since those names are process-wide.
	core(
		"Copy into own parent test",
		&["--test", "copy_own_parent_test"],
	),
	core("Copy progress test", &["--test", "copy_progress_test"]),
	core(
		"Browse streaming bridge test",
		&["--test", "browse_streaming_bridge_test"],
	),
	core(
		"Proxy pairing protocol test",
		&["--test", "proxy_pairing_protocol_test"],
	),
	core("Relay pairing test", &["--test", "relay_pairing_test"]),
	core(
		"Volume fingerprint stability test",
		&["--test", "volume_fingerprint_stability_test"],
	),
	core(
		"Volume tracking with test volumes",
		&["--test", "volume_tracking_with_test_volumes"],
	),
	// One arena insert must not rebuild the file type registry.
	core("Arena insert cost test", &["--test", "arena_insert_cost"]),
	// The event log analyzer the sync suites use, checked on its own.
	core("Event log analyzer", &["--test", "analyze_events"]),
	// The backup format crate: unit tests, the vectors_are_current check and
	// the conformance pass over the checked-in vectors.
	TestSuite {
		name: "Backup format crate",
		package: "sd-backup-format",
		test_args: &[],
		features: None,
		group: Group::Integration,
	},
	// The format's content hashes against sd-core's.
	core(
		"Backup format hashes test",
		&["--test", "backup_format_hashes_test"],
	),
	// R8 source runtime acceptance (docs/core/acceptance/source-runtime.md):
	// the single-daemon rows, the two-process replication rows, and the
	// store crate's own suites, which carry the store-level rows.
	// The MCP server is an sd-cli subcommand, so its suite builds that crate
	// too; it rides the shorter acceptance job rather than the integration
	// one, which sits near the hour.
	acceptance("sd-cli", "MCP server test", &["--test", "mcp_test"]),
	// Agent grants (docs/core/design/agent-grants.md): scope, expiry,
	// revocation and protected files in the core, and `sd grant` end to end.
	acceptance(
		"sd-core",
		"Agent grants acceptance test",
		&["--test", "agent_grants_acceptance_test"],
	),
	acceptance("sd-cli", "Grant CLI test", &["--test", "grant_test"]),
	// Agent writes (docs/core/design/agent-writes.md): preconditions, keep
	// both on a create collision, staging, undo and protected files.
	acceptance(
		"sd-core",
		"Agent writes acceptance test",
		&["--test", "agent_writes_acceptance_test"],
	),
	// Worktree snapshots (docs/core/design/worktree-snapshots.md): capture
	// against real git repositories, and the store conformance rules.
	acceptance(
		"sd-core",
		"Worktree snapshot acceptance test",
		&["--test", "worktree_snapshot_acceptance_test"],
	),
	// The worktree snapshot scheduler (docs/core/design/snapshot-scheduler.md):
	// cadence on a paused clock, flush barriers, fencing, sleep notices, and
	// real capture driven by the watcher.
	acceptance(
		"sd-core",
		"Snapshot scheduler test",
		&["--test", "snapshotter_test"],
	),
	// Worktree materialization: rebuilding a worktree from a snapshot in a
	// new directory, checked against the source with real git.
	acceptance(
		"sd-core",
		"Worktree handoff materialize test",
		&["--test", "worktree_handoff_test"],
	),
	// The agent MCP endpoint over HTTP: the read tools and refusals, and the
	// write tools on top of the agent write operations.
	acceptance(
		"sd-core",
		"Agent MCP acceptance test",
		&["--test", "agent_mcp_acceptance_test"],
	),
	acceptance(
		"sd-core",
		"Agent MCP writes test",
		&["--test", "agent_mcp_writes_test"],
	),
	// Conditional writes against an S3-compatible service. CI starts
	// SeaweedFS for it; it skips with a reason where SD_TEST_S3_ENDPOINT is
	// unset unless SD_REQUIRE_S3 is set.
	acceptance(
		"sd-core",
		"Bucket conditional writes test",
		&["--test", "bucket_conditional_writes_test"],
	),
	// The backup bucket store on the same server: the probe, both commit
	// races, listing ages, and idempotent object writes. Skips like the
	// suite above.
	acceptance(
		"sd-core",
		"Backup bucket test",
		&["--test", "backup_bucket_test"],
	),
	// A space backed up into a drive on the same server: create, upload,
	// edit, same-holder races and conflict copies, and no plaintext or
	// content hash in any request. Skips like the suite above.
	acceptance(
		"sd-core",
		"Backup upload test",
		&["--test", "backup_upload_test"],
	),
	// A drive's device list on the same server: attach through the bucket
	// inbox, revoke, rotate and repair past a garbage head. Skips like the
	// suite above.
	acceptance(
		"sd-core",
		"Backup devices test",
		&["--test", "backup_devices_test"],
	),
	// A drive committed into the same server reads back, restores into a
	// new directory and refuses a rolled back head. Skips like the suite
	// above.
	acceptance(
		"sd-core",
		"Backup restore live test",
		&["--test", "backup_restore_live_test"],
	),
	// A space backed up, listed and restored through the daemon's RPC
	// socket on the same server. Skips like the suite above.
	acceptance(
		"sd-core",
		"Backup daemon restore test",
		&["--test", "backup_daemon_restore_test"],
	),
	// Garbage collection on the same server: retention, a live upload lease
	// deferring collection, and a collector racing a stalled commit. Skips
	// like the suite above.
	acceptance(
		"sd-core",
		"Backup GC live test",
		&["--test", "backup_gc_live_test"],
	),
	// Agents on a bucket source: track, grant a prefix, read, grep, and
	// write with preconditions against the same server.
	acceptance(
		"sd-core",
		"Bucket agent acceptance test",
		&["--test", "bucket_agent_acceptance_test"],
	),
	// Tracking a bucket prefix lists it into the source store, search finds
	// its objects, and a listing again picks up added and deleted ones.
	acceptance(
		"sd-core",
		"Bucket index test",
		&["--test", "bucket_index_test"],
	),
	// A bucket prefix as a folder or workspace space, granted to an agent
	// that works in it through the space endpoint and its event stream.
	acceptance(
		"sd-core",
		"Bucket space test",
		&["--test", "bucket_space_test"],
	),
	// A file from outside every space copied into one, with the provenance
	// row that follows it through moves, undo and deletion.
	acceptance(
		"sd-core",
		"Space copy-in test",
		&["--test", "space_copy_in_test"],
	),
	// Any folder as a space, a workspace space created empty, and the deep
	// scope a space decides (docs/core/design/spaces.md).
	acceptance("sd-core", "Spaces test", &["--test", "spaces_test"]),
	// The space event log: who made each change, under which authority
	// epoch, and the per-file preconditions writes carry.
	acceptance(
		"sd-core",
		"Space events test",
		&["--test", "space_events_test"],
	),
	// Space versioning: kept versions, retention, snapshots, restore through
	// the write path and the .sdspace round trip.
	acceptance(
		"sd-core",
		"Space versioning test",
		&["--test", "space_versioning_test"],
	),
	// Restores from a backup drive through the write path, with the
	// backup as the fallback for versions local retention pruned.
	acceptance(
		"sd-core",
		"Backup restore test",
		&["--test", "backup_restore_test"],
	),
	// A backup drive read through the mount cache leaves no plaintext on
	// disk.
	acceptance(
		"sd-core",
		"Backup cache plaintext test",
		&["--test", "backup_cache_plaintext_test"],
	),
	// The agent endpoint's security suites, against the M1 checklist in
	// docs/core/design/agent-access-threat-model.md: the space endpoint's
	// REST surface and its write gates, path containment, signed and
	// standing grants, and the grant audit.
	acceptance("sd-core", "Agent REST test", &["--test", "agent_rest_test"]),
	acceptance(
		"sd-core",
		"Agent containment test",
		&["--test", "agent_containment_test"],
	),
	acceptance(
		"sd-core",
		"Signed grants test",
		&["--test", "signed_grants_test"],
	),
	acceptance(
		"sd-core",
		"Agent audit test",
		&["--test", "agent_audit_test"],
	),
	// The agent endpoint over TLS and beyond loopback.
	acceptance(
		"sd-core",
		"Agent MCP TLS test",
		&["--test", "agent_mcp_tls_test"],
	),
	// OAuth on the agent MCP endpoint (docs/cli/mcp-oauth.mdx): discovery,
	// registration, the PKCE code flow, refresh rotation and revocation.
	acceptance(
		"sd-core",
		"Agent MCP OAuth test",
		&["--test", "agent_mcp_oauth_test"],
	),
	acceptance(
		"sd-core",
		"Source runtime acceptance test",
		&["--test", "source_runtime_acceptance_test"],
	),
	acceptance(
		"sd-core",
		"Source replication test",
		&["--test", "source_replication_test"],
	),
	acceptance("sd-store", "Store crate tests", &[]),
	// FDA entries drop and file operations acceptance
	// (docs/core/acceptance/entries-drop-and-file-operations.md): the
	// single-daemon rows, plus the product-behavior suites the matrix cites
	// that were not yet registered.
	acceptance(
		"sd-core",
		"Entries drop acceptance test",
		&["--test", "entries_drop_acceptance_test"],
	),
	acceptance(
		"sd-core",
		"Copy action test",
		&["--test", "copy_action_test"],
	),
	acceptance(
		"sd-core",
		"Delete strategy test",
		&["--test", "delete_strategy_test"],
	),
	acceptance("sd-core", "Search test", &["--test", "search_test"]),
	acceptance(
		"sd-core",
		"Grep acceptance test",
		&["--test", "grep_acceptance_test"],
	),
	acceptance(
		"sd-core",
		"Video header acceptance test",
		&["--test", "video_header_acceptance_test"],
	),
	acceptance(
		"sd-core",
		"Source hashing test",
		&["--test", "source_hashing_test"],
	),
	acceptance(
		"sd-core",
		"Library backup test",
		&["--test", "library_backup_test"],
	),
	acceptance(
		"sd-core",
		"Library tag count test",
		&["--test", "library_tag_count_test"],
	),
	acceptance(
		"sd-core",
		"Content search acceptance test",
		&["--test", "content_search_acceptance_test"],
	),
	// The store's text and vector indexes: folder bounds and exclusions
	// applied before ranking.
	acceptance(
		"sd-store",
		"Store search index tests",
		&["--test", "content_text", "--test", "vectors"],
	),
	// Candidate validation step 4 (docs/core/acceptance/candidate-validation.md):
	// a killed first walk heals on a volume the volume list hides.
	acceptance(
		"sd-core",
		"Hidden volume heal acceptance test",
		&["--test", "hidden_volume_heal_acceptance_test"],
	),
	// Candidate validation step 4: changes made while the daemon is stopped
	// reach the index on restart.
	acceptance(
		"sd-core",
		"Stopped daemon reconcile acceptance test",
		&["--test", "stopped_daemon_reconcile_acceptance_test"],
	),
	// Case-only renames on a case-insensitive volume and alternate spellings
	// of a tracked folder. The case-insensitive half needs ext4 casefold and
	// skips with a reason on a kernel without it.
	acceptance(
		"sd-core",
		"Path spelling acceptance test",
		&["--test", "path_spelling_acceptance_test"],
	),
	acceptance(
		"sd-core",
		"Folder rename test",
		&["--test", "folder_rename_test"],
	),
	acceptance(
		"sd-core",
		"Resource events test",
		&["--test", "resource_events_test"],
	),
	// Locked volumes L1, L2 and plain L4 (docs/core/acceptance/volumes.md):
	// loop-mounted volumes unmounted with their mount points left behind,
	// and remounted under the running daemon. Skips with a reason where
	// there is no sudo or no loop device.
	acceptance(
		"sd-core",
		"Locked volumes acceptance test",
		&["--test", "locked_volumes_acceptance_test"],
	),
	// Locked volumes L3 and L4 on ZFS: a file-backed pool with an encrypted
	// dataset locked and unlocked under the running daemon. Skips with a
	// reason where there is no sudo, no zfs userland or no zfs module.
	acceptance(
		"sd-core",
		"ZFS locked volumes acceptance test",
		&["--test", "zfs_locked_volumes_acceptance_test"],
	),
	// Add to Library step 4 (docs/core/acceptance/add-to-library.md row 10):
	// an on-source catalog keeps a library copy that answers while the
	// loop-mounted drive is away. Skips like the locked volumes suite.
	acceptance(
		"sd-core",
		"Offline copy acceptance test",
		&["--test", "offline_copy_acceptance_test"],
	),
	// Candidate validation step 4, disk full: a walk whose store runs out of
	// space on a loop-mounted volume fails as disk full instead of hanging,
	// and the heal finishes it once there is room. Skips like the locked
	// volumes suite. It runs on the hosted image because it takes down the
	// Blacksmith VM the acceptance job runs on (FAN-11240).
	TestSuite {
		name: "Disk full acceptance test",
		package: "sd-core",
		test_args: &["--test", "disk_full_acceptance_test"],
		features: None,
		group: Group::Hosted,
	},
	// A track on a nearly full data disk whose first walk cannot start
	// fails visibly, keeps the source registered, and the heal walks it once
	// there is room. Skips like the locked volumes suite.
	acceptance(
		"sd-core",
		"Track on a full data disk acceptance test",
		&["--test", "track_full_data_disk_acceptance_test"],
	),
	// A track whose first walk is refused fails visibly, keeps the source
	// registered and marked unfinished, and the heal walks it once the
	// refusal clears.
	acceptance(
		"sd-core",
		"Track with a refused first walk acceptance test",
		&["--test", "track_refused_walk_acceptance_test"],
	),
	// A source whose drive snapshot is missing or unusable at restart lists
	// from a map rebuilt out of its store before any walk runs.
	acceptance(
		"sd-core",
		"Snapshot rebuild acceptance test",
		&["--test", "snapshot_rebuild_acceptance_test"],
	),
	// A daemon with two libraries lists every library's sources, before and
	// after a restart, whichever order the data directory lists them in.
	acceptance(
		"sd-core",
		"Multi library acceptance test",
		&["--test", "multi_library_acceptance_test"],
	),
	// Add to Library core half (docs/core/acceptance/add-to-library.md):
	// defaults and overrides, volume registration, placement, managed
	// directory exclusion, and removal that keeps the catalog.
	acceptance(
		"sd-core",
		"Add to Library acceptance test",
		&["--test", "add_to_library_acceptance_test"],
	),
	// sources.relocate: a source whose folder moved keeps its records and
	// their identities under the new root, and the move survives a restart.
	acceptance(
		"sd-core",
		"Relocate source acceptance test",
		&["--test", "relocate_source_acceptance_test"],
	),
	// The EXIF metadata pass behind identification: one image facet row
	// per content hash, re-read when the bytes change, none for a source
	// added without content identification.
	acceptance(
		"sd-core",
		"EXIF enrich acceptance test",
		&["--test", "exif_enrich_acceptance_test"],
	),
	// What the file queries report about hashed, thumbnailed images: the
	// content identity on listing and lookup, and the thumbnail tile.
	acceptance(
		"sd-core",
		"File content listing acceptance test",
		&["--test", "file_content_listing_test"],
	),
	// The extension runtime. Its own build with the `wasm` feature: wasmer
	// in sd-core adds minutes to every test binary link, which took the
	// integration group from 51 to 78 minutes when the whole group carried
	// the feature.
	TestSuite {
		name: "WASM extension test",
		package: "sd-core",
		test_args: &["--test", "wasm_extension_test"],
		features: Some("wasm"),
		group: Group::Acceptance,
	},
	// Scene descriptions in content search: a `scene` sidecar found through
	// `search.content` with its shot range. Its own build with the
	// off-by-default `video-shots` feature that gates the indexing.
	TestSuite {
		name: "Scene search acceptance test",
		package: "sd-core",
		test_args: &["--test", "scene_search_acceptance_test"],
		features: Some("video-shots"),
		group: Group::Acceptance,
	},
	// Proxies, shot detection and clip probes on the linked FFmpeg
	// libraries. The tests make their own media with those libraries, so no
	// ffmpeg executable is needed. One build with the off-by-default footage
	// features serves both suites.
	TestSuite {
		name: "Footage proxy unit tests",
		package: "sd-core",
		test_args: &["--lib", "ops::proxies"],
		features: Some("video-proxies,video-shots,footage-clips"),
		group: Group::Unit,
	},
	TestSuite {
		name: "Footage shot and clip unit tests",
		package: "sd-core",
		test_args: &["--lib", "ops::media"],
		features: Some("video-proxies,video-shots,footage-clips"),
		group: Group::Unit,
	},
	// Video thumbnails and thumbstrips on the linked libraries, which the
	// footage features turn on through `ffmpeg`.
	TestSuite {
		name: "Video thumbnail unit tests",
		package: "sd-core",
		test_args: &["--lib", "service::thumbs"],
		features: Some("video-proxies,video-shots,footage-clips"),
		group: Group::Unit,
	},
	// The Linux FUSE mount. Its own build with the `fuse` feature; it skips
	// with a reason where /dev/fuse or fusermount3 is missing unless
	// SD_REQUIRE_FUSE is set.
	TestSuite {
		name: "FUSE mount test",
		package: "sd-core",
		test_args: &["--test", "fuse_mount_test"],
		features: Some("fuse"),
		group: Group::Acceptance,
	},
	// A bucket space mounted through the thin client and read: prefix
	// directories, empty directory markers, block-edge reads, and an object
	// read afresh after it changes in the bucket.
	TestSuite {
		name: "Bucket mount test",
		package: "sd-core",
		test_args: &["--test", "bucket_mount_test"],
		features: Some("fuse"),
		group: Group::Acceptance,
	},
	// core("Sync event log test", &["--test", "sync_event_log_test"]),
	// core("Sync metrics test", &["--test", "sync_metrics_test"]),
	// core("Sync backfill test", &["--test", "sync_backfill_test"]),
];

/// Which part of `CORE_TESTS` to run
///
/// CI runs each group as its own job, and the acceptance group as two, so
/// they compile and run in parallel; locally the default runs everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
	All,
	Group(Group),
	/// Half of the acceptance group: the suites with their own feature build,
	/// or the rest. Each feature set compiles sd-core again, so CI gives the
	/// two halves a runner each to stay under the job's time limit.
	Acceptance {
		feature_builds: bool,
	},
}

impl Selection {
	fn includes(self, suite: &TestSuite) -> bool {
		match self {
			Selection::All => true,
			Selection::Group(group) => suite.group == group,
			Selection::Acceptance { feature_builds } => {
				suite.group == Group::Acceptance && suite.features.is_some() == feature_builds
			}
		}
	}
}

/// Test result for a single test suite
#[derive(Debug)]
pub struct TestResult {
	pub name: String,
	pub passed: bool,
}

/// Run the selected core test suites with progress tracking
pub fn run_tests(verbose: bool, selection: Selection) -> Result<Vec<TestResult>> {
	let suites: Vec<&TestSuite> = CORE_TESTS
		.iter()
		.filter(|suite| selection.includes(suite))
		.collect();
	let total_tests = suites.len();
	if total_tests == 0 {
		anyhow::bail!("{selection:?} selects no suite in CORE_TESTS; refusing to report a pass");
	}
	let mut results = Vec::new();

	println!();
	println!("{}", "Spacedrive Core Tests Runner".bright_cyan().bold());
	println!("Running {} test suite(s)\n", total_tests);

	let overall_start = Instant::now();

	for (index, test_suite) in suites.into_iter().enumerate() {
		let current = index + 1;

		print!("[{}/{}] ", current, total_tests);
		print!("{} ", "●".bright_blue());
		println!("{}", test_suite.name.bold());

		let args_display = test_suite.test_args.join(" ");
		println!("      {} {}", "args:".dimmed(), args_display.dimmed());

		let test_start = Instant::now();

		let mut cmd = Command::new("cargo");
		cmd.args(test_suite.build_args());

		if !verbose {
			cmd.stdout(std::process::Stdio::null());
			cmd.stderr(std::process::Stdio::null());
		}

		let status = cmd
			.status()
			.context(format!("Failed to execute test: {}", test_suite.name))?;

		let duration = test_start.elapsed().as_secs();
		let exit_code = status.code().unwrap_or(-1);
		let passed = status.success();

		if passed {
			println!("      {} {}s\n", "✓".bright_green(), duration);
		} else {
			println!(
				"      {} {}s (exit code: {})\n",
				"✗".bright_red(),
				duration,
				exit_code
			);
		}

		results.push(TestResult {
			name: test_suite.name.to_string(),
			passed,
		});
	}

	let total_duration = overall_start.elapsed();
	print_summary(&results, total_duration);

	Ok(results)
}

/// Print test results summary
fn print_summary(results: &[TestResult], total_duration: std::time::Duration) {
	let total_tests = results.len();
	let passed_tests: Vec<_> = results.iter().filter(|r| r.passed).collect();
	let failed_tests: Vec<_> = results.iter().filter(|r| !r.passed).collect();

	let minutes = total_duration.as_secs() / 60;
	let seconds = total_duration.as_secs() % 60;

	println!("{}", "Test Results Summary".bright_cyan().bold());
	println!("{} {}m {}s\n", "Total time:".dimmed(), minutes, seconds);

	if !passed_tests.is_empty() {
		println!(
			"{} {}/{}",
			"✓ Passed".bright_green().bold(),
			passed_tests.len(),
			total_tests
		);
		for result in passed_tests {
			println!("  {} {}", "✓".bright_green(), result.name);
		}
		println!();
	}

	if !failed_tests.is_empty() {
		println!(
			"{} {}/{}",
			"✗ Failed".bright_red().bold(),
			failed_tests.len(),
			total_tests
		);
		for result in failed_tests {
			println!("  {} {}", "✗".bright_red(), result.name);
		}
		println!();
	}
}
