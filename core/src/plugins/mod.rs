//! Built-in capability registry.
//!
//! Spacedrive compiles heavy subsystems (FFmpeg, Whisper, local ONNX, WASM
//! extensions, FUSE/NFS mounts) behind opt-in Cargo features so the core binary
//! stays lean when a target omits them. Clients query this module through
//! `plugins.list` and `extensions.list` to see what the running binary supports.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::context::CoreContext;

/// Whether a capability is governed by compile-time Cargo features or a host runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
	Builtin,
	Runtime,
}

/// Metadata and availability for a single compiled capability module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PluginInfo {
	pub id: String,
	pub name: String,
	pub description: String,
	pub kind: PluginKind,
	/// Cargo feature flag controlling compilation of this capability.
	pub feature: String,
	pub enabled: bool,
	/// Sub-capabilities supplied when `enabled` is true.
	pub capabilities: Vec<String>,
	/// Explanation shown when the capability is disabled in this build or runtime.
	pub reason: Option<String>,
}

struct BuiltinSpec {
	id: &'static str,
	name: &'static str,
	description: &'static str,
	kind: PluginKind,
	feature: &'static str,
	enabled: bool,
	capabilities: &'static [&'static str],
}

const BUILTIN_SPECS: &[BuiltinSpec] = &[
	BuiltinSpec {
		id: "ai-cloud",
		name: "Cloud AI Inference",
		description: "Provider registry and opt-in cloud caption inference",
		kind: PluginKind::Builtin,
		feature: "ai-cloud",
		enabled: cfg!(feature = "ai-cloud"),
		capabilities: &["ai.infer", "cloud-caption"],
	},
	BuiltinSpec {
		id: "ai-local",
		name: "Local ONNX Inference",
		description: "On-device ONNX Runtime models and local semantic embeddings",
		kind: PluginKind::Builtin,
		feature: "ai-local",
		enabled: cfg!(feature = "ai-local"),
		capabilities: &["ai.infer", "local-embeddings", "local-onnx"],
	},
	BuiltinSpec {
		id: "ffmpeg",
		name: "FFmpeg Media Engine",
		description: "In-process FFmpeg decoding, probing, and audio extraction",
		kind: PluginKind::Builtin,
		feature: "ffmpeg",
		enabled: cfg!(feature = "ffmpeg"),
		capabilities: &["video-thumbnails", "audio-extraction", "media-probing"],
	},
	BuiltinSpec {
		id: "footage-clips",
		name: "Footage Clips & Timeline",
		description: "Footage clip search, inspection, and rough-cut timeline export",
		kind: PluginKind::Builtin,
		feature: "footage-clips",
		enabled: cfg!(feature = "footage-clips"),
		capabilities: &[
			"media.clips.search",
			"media.footage.read",
			"media.timeline.export",
		],
	},
	BuiltinSpec {
		id: "fuse",
		name: "FUSE Filesystem Mount",
		description: "Read-only FUSE mounts backed by indexed sources",
		kind: PluginKind::Builtin,
		feature: "fuse",
		enabled: cfg!(feature = "fuse"),
		capabilities: &["fuse-mount"],
	},
	BuiltinSpec {
		id: "heif",
		name: "HEIF Imaging",
		description: "HEIF and HEIC image decoding support",
		kind: PluginKind::Builtin,
		feature: "heif",
		enabled: cfg!(feature = "heif"),
		capabilities: &["heif-decoding"],
	},
	BuiltinSpec {
		id: "nfs",
		name: "Localhost NFS Server",
		description: "Read-only localhost NFSv3 mounts for macOS and Linux",
		kind: PluginKind::Builtin,
		feature: "nfs",
		enabled: cfg!(feature = "nfs"),
		capabilities: &["nfs-mount"],
	},
	BuiltinSpec {
		id: "speech-to-text",
		name: "Speech-to-Text (Whisper)",
		description: "Audio speech recognition for transcripts and footage subtitles",
		kind: PluginKind::Builtin,
		feature: "speech-to-text",
		enabled: cfg!(feature = "speech-to-text"),
		capabilities: &["whisper-transcription", "media.footage.transcribe"],
	},
	BuiltinSpec {
		id: "video-proxies",
		name: "Video Proxies",
		description: "Lightweight proxy transcoding for footage playback",
		kind: PluginKind::Builtin,
		feature: "video-proxies",
		enabled: cfg!(feature = "video-proxies"),
		capabilities: &["video-proxies", "media.footage.proxy"],
	},
	BuiltinSpec {
		id: "video-shots",
		name: "Video Shot Detection",
		description: "Shot boundary detection and keyframe sidecar extraction",
		kind: PluginKind::Builtin,
		feature: "video-shots",
		enabled: cfg!(feature = "video-shots"),
		capabilities: &["shot-detection", "media.footage.shots"],
	},
	BuiltinSpec {
		id: "wasm",
		name: "WASM Extension Runtime",
		description: "Sandboxed WebAssembly runtime for user and bundled extensions",
		kind: PluginKind::Runtime,
		feature: "wasm",
		enabled: cfg!(feature = "wasm"),
		capabilities: &[
			"extension-runtime",
			"extension-jobs",
			"custom-file-kinds",
			"extension-views",
		],
	},
];

impl BuiltinSpec {
	fn to_info(&self) -> PluginInfo {
		PluginInfo {
			id: self.id.to_string(),
			name: self.name.to_string(),
			description: self.description.to_string(),
			kind: self.kind,
			feature: self.feature.to_string(),
			enabled: self.enabled,
			capabilities: self.capabilities.iter().map(|c| (*c).to_string()).collect(),
			reason: (!self.enabled).then(|| {
				format!(
					"This binary was built without the '{}' feature",
					self.feature
				)
			}),
		}
	}
}

/// Return the canonical list of built-in capabilities and compile-time enablement.
pub fn builtin_plugins() -> Vec<PluginInfo> {
	BUILTIN_SPECS.iter().map(BuiltinSpec::to_info).collect()
}

/// Look up a single capability by its stable identifier.
pub fn get(id: &str) -> Option<PluginInfo> {
	BUILTIN_SPECS
		.iter()
		.find(|spec| spec.id == id)
		.map(BuiltinSpec::to_info)
}

/// Return whether the named capability is compiled into this binary.
pub fn is_enabled(id: &str) -> bool {
	BUILTIN_SPECS
		.iter()
		.find(|spec| spec.id == id)
		.is_some_and(|spec| spec.enabled)
}

/// Return sorted Cargo feature identifiers enabled in this build.
pub fn enabled_features() -> Vec<String> {
	BUILTIN_SPECS
		.iter()
		.filter(|spec| spec.enabled)
		.map(|spec| spec.feature.to_string())
		.collect()
}

/// Collect built-in capabilities enriched with runtime availability from `CoreContext`.
pub async fn collect_plugins(context: &CoreContext) -> Vec<PluginInfo> {
	let mut plugins = builtin_plugins();

	#[cfg(feature = "wasm")]
	if context.get_plugin_manager().await.is_none() {
		if let Some(wasm) = plugins.iter_mut().find(|plugin| plugin.id == "wasm") {
			wasm.enabled = false;
			wasm.reason = Some("Extension runtime has not started".to_string());
		}
	}

	#[cfg(not(feature = "wasm"))]
	let _ = context;

	plugins
}
