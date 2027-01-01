//! What the sidebar lists, as plain data with no gpui in it: the snapshot a
//! library's queries return, and the sections and rows built from it.
//!
//! React's counterpart is `components/Sidebar/index.tsx` (`packages/interface/
//! src/`, lines 192-620), which builds the same sections from the same
//! queries. The sections here are the card's: destinations, Places (system
//! folders), Locations (sources), Devices, Volumes and Tags.

use std::path::PathBuf;

use sd_native_services::wire::{
	Device, DiskType, MountType, OperatingSystem, SdPath, SourceInfo, SystemFolder, Tag, Volume,
};
use uuid::Uuid;

/// The answers of the five sidebar queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarData {
	pub system_folders: Vec<SystemFolder>,
	pub sources: Vec<SourceInfo>,
	pub devices: Vec<Device>,
	pub volumes: Vec<Volume>,
	pub tags: Vec<Tag>,
}

/// What clicking a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
	/// Browse a folder in the explorer.
	Browse(SdPath),
	/// Nothing; the string is the tooltip that says why.
	Disabled(&'static str),
}

/// What leads a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
	/// A bold Phosphor glyph (`SidebarItem.tsx:104`), by kebab-case name.
	Glyph(&'static str),
	/// Official WebP art by name, at 18px (`index.tsx:465`).
	Art(&'static str),
	/// A `TagDot size="md"` in `0xRRGGBB`.
	Dot(u32),
}

/// How a row's text reads: `text-sidebar-ink-dull`, or the muted
/// `text-sidebar-ink-faint` of an unavailable source (R-SB-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
	Default,
	Muted,
}

/// A trailing status glyph with its tooltip (R-SB-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
	pub glyph: &'static str,
	pub tooltip: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
	/// Stable across refetches.
	pub id: String,
	pub label: String,
	pub mark: Mark,
	pub target: Target,
	pub tone: Tone,
	pub status: Option<Status>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
	pub id: &'static str,
	/// The heading; the first section has none.
	pub title: Option<&'static str>,
	pub rows: Vec<Row>,
}

/// The tooltip of a row whose destination has no route yet.
pub const NOT_YET: &str = "Not available yet";

/// The tooltip of a row on a device missing from the device list. Its path
/// means nothing without the device, least of all a path on this one.
pub const UNKNOWN_DEVICE: &str = "Spacedrive doesn't know which device this is on";

/// The tooltip of a row on another device whose slug also names this one:
/// its path would open this device's files.
pub const READS_AS_THIS_DEVICE: &str =
	"Spacedrive can't tell the device from the one you're using by its short name";

/// The tooltip of a row on a device that shares its slug with another one.
pub const READS_AS_ANOTHER_DEVICE: &str =
	"Spacedrive can't tell the device from another one by its short name";

/// The tooltip of a row on another device while the list does not say which
/// device is this one, so its slug may be this one's.
pub const UNKNOWN_THIS_DEVICE: &str = "Spacedrive doesn't know yet which device you're using";

/// The slug that names this device whatever its own is, to the explorer and
/// to core. A device called "Local" gets it too.
const LOCAL: &str = "local";

impl Row {
	fn new(id: impl Into<String>, label: impl Into<String>, mark: Mark, target: Target) -> Row {
		Row {
			id: id.into(),
			label: label.into(),
			mark,
			target,
			tone: Tone::Default,
			status: None,
		}
	}

	/// Whether this row is where `current` is. A row is active only at its
	/// exact folder, never inside it (`SidebarItem.tsx:26-67`).
	pub fn is_active(&self, current: Option<&SdPath>) -> bool {
		match (&self.target, current) {
			(Target::Browse(target), Some(current)) => same_place(target, current),
			_ => false,
		}
	}

	pub fn is_disabled(&self) -> bool {
		matches!(self.target, Target::Disabled(_))
	}
}

/// Two places are the same when they name the same device and folder.
/// `Path` equality ignores a trailing slash.
pub fn same_place(a: &SdPath, b: &SdPath) -> bool {
	a == b
}

/// Phosphor names of the destination rows (`index.tsx:387-444`). Photos is
/// left out: React shows it only when a photo source exists.
const DESTINATIONS: [(&str, &str); 7] = [
	("Home", "house"),
	("Recents", "clock"),
	("Screenshots", "camera"),
	("Videos", "film-strip"),
	("Storage", "hard-drives"),
	("Protection", "shield-check"),
	("Trash", "trash"),
];

impl SidebarData {
	/// The device this app runs on. The library's own sources live on it;
	/// a replica names its device, and so does every volume.
	pub fn current_device(&self) -> Option<&Device> {
		self.devices.iter().find(|device| device.is_current)
	}

	/// The slug that addresses the device `id`, or why none does. Paths name
	/// devices by slug, and core keeps slugs apart only within a library: a
	/// paired device outside it can have this device's slug, or a third
	/// one's. This device's own slug always means this device.
	fn device_slug(&self, id: Uuid) -> Result<&str, &'static str> {
		let device = self
			.devices
			.iter()
			.find(|device| device.id == id)
			.ok_or(UNKNOWN_DEVICE)?;
		let slug = device.slug.as_str();
		if device.is_current {
			return Ok(slug);
		}
		let here = self.current_device().ok_or(UNKNOWN_THIS_DEVICE)?;
		if slug == LOCAL || slug == here.slug || self.is_system_folder_slug(slug) {
			return Err(READS_AS_THIS_DEVICE);
		}
		let shared = self
			.devices
			.iter()
			.any(|other| other.id != id && other.slug == slug);
		if shared {
			return Err(READS_AS_ANOTHER_DEVICE);
		}
		Ok(slug)
	}

	/// Whether the daemon names this device `slug` in its system folders. That
	/// is the slug core takes for this device, which a library that had it
	/// taken lists under another.
	fn is_system_folder_slug(&self, slug: &str) -> bool {
		self.system_folders.iter().any(
			|folder| matches!(&folder.sd_path, SdPath::Physical { device_slug, .. } if device_slug == slug),
		)
	}

	fn system_folder(&self, name: &str) -> Option<&SystemFolder> {
		self.system_folders
			.iter()
			.find(|folder| folder.name == name)
	}

	/// Every section, in React's order with the card's additions after Places.
	pub fn sections(&self) -> Vec<Section> {
		let mut sections = vec![Section {
			id: "destinations",
			title: None,
			rows: self.destinations(),
		}];
		let places = self.places();
		if !places.is_empty() {
			sections.push(Section {
				id: "places",
				title: Some("Places"),
				rows: places,
			});
		}
		let locations = self.locations();
		if !locations.is_empty() {
			sections.push(Section {
				id: "locations",
				title: Some("Locations"),
				rows: locations,
			});
		}
		let devices = self.device_rows();
		if !devices.is_empty() {
			sections.push(Section {
				id: "devices",
				title: Some("Devices"),
				rows: devices,
			});
		}
		let volumes = self.volume_rows();
		if !volumes.is_empty() {
			sections.push(Section {
				id: "volumes",
				title: Some("Volumes"),
				rows: volumes,
			});
		}
		let tags = self.tag_rows();
		if !tags.is_empty() {
			sections.push(Section {
				id: "tags",
				title: Some("Tags"),
				rows: tags,
			});
		}
		// A row that leads nowhere yet is not shown: it appears once it has a
		// route. One that is only out of reach for now (offline, locked) stays.
		for section in &mut sections {
			section
				.rows
				.retain(|row| row.target != Target::Disabled(NOT_YET));
		}
		sections.retain(|section| !section.rows.is_empty());
		sections
	}

	/// Home and Trash browse the system folder of that name when the daemon
	/// reports one; the rest have no route in the native client yet.
	fn destinations(&self) -> Vec<Row> {
		DESTINATIONS
			.iter()
			.map(|&(label, glyph)| {
				let target = match label {
					"Home" | "Trash" => self
						.system_folder(label)
						.map(|folder| Target::Browse(folder.sd_path.clone()))
						.unwrap_or(Target::Disabled(NOT_YET)),
					_ => Target::Disabled(NOT_YET),
				};
				Row::new(
					format!("destination:{label}"),
					label,
					Mark::Glyph(glyph),
					target,
				)
			})
			.collect()
	}

	/// System folders, with Home's own art (`index.tsx:448-480`).
	fn places(&self) -> Vec<Row> {
		self.system_folders
			.iter()
			.map(|folder| {
				let art = if folder.name == "Home" {
					"Home"
				} else {
					"Folder"
				};
				Row::new(
					format!("place:{}", folder.path.display()),
					folder.name.clone(),
					Mark::Art(art),
					Target::Browse(folder.sd_path.clone()),
				)
			})
			.collect()
	}

	/// Sources. One with a root browses it on the device it is on; an
	/// unattached one is muted with the Offline glyph (R-SB-7).
	fn locations(&self) -> Vec<Row> {
		let here = self.current_device().map(|device| device.slug.as_str());
		self.sources
			.iter()
			.map(|source| {
				let slug = match source.device_id {
					Some(id) => self.device_slug(id),
					None => here.ok_or(UNKNOWN_DEVICE),
				};
				let target = match (&source.root, slug) {
					(Some(root), Ok(slug)) if source.attached => Target::Browse(SdPath::Physical {
						device_slug: slug.to_owned(),
						path: PathBuf::from(root),
					}),
					(_, _) if !source.attached => Target::Disabled("Offline"),
					(Some(_), Err(why)) => Target::Disabled(why),
					_ => Target::Disabled(NOT_YET),
				};
				let mut row = Row::new(
					format!("source:{}", source.id),
					source.name.clone(),
					Mark::Art(source_art(source)),
					target,
				);
				if !source.attached {
					row.tone = Tone::Muted;
					row.status = Some(Status {
						glyph: "plugs",
						tooltip: "Offline",
					});
				}
				row
			})
			.collect()
	}

	/// Devices browse from their root. An offline device that is not this one
	/// cannot be browsed, nor one its slug does not single out.
	fn device_rows(&self) -> Vec<Row> {
		self.devices
			.iter()
			.map(|device| {
				let reachable = device.is_current || device.is_online;
				let target = match self.device_slug(device.id) {
					_ if !reachable => Target::Disabled("Offline"),
					Ok(slug) => Target::Browse(SdPath::Physical {
						device_slug: slug.to_owned(),
						path: PathBuf::from("/"),
					}),
					Err(why) => Target::Disabled(why),
				};
				let mut row = Row::new(
					format!("device:{}", device.id),
					device.name.clone(),
					Mark::Art(device_art(device.os)),
					target,
				);
				if !reachable {
					row.tone = Tone::Muted;
					row.status = Some(Status {
						glyph: "plugs",
						tooltip: "Offline",
					});
				}
				row
			})
			.collect()
	}

	/// Volumes browse their mount point on their device. One whose
	/// device is not listed, or not singled out by its slug, is disabled until
	/// a reload settles it: it must never carry this device's slug, which
	/// would show this device's files as the volume's.
	fn volume_rows(&self) -> Vec<Row> {
		self.volumes
			.iter()
			.filter(|volume| is_users_volume(volume))
			.map(|volume| {
				let (target, status) = match self.device_slug(volume.device_id) {
					_ if volume.locked => (
						Target::Disabled("Locked"),
						Some(Status {
							glyph: "lock",
							tooltip: "Locked",
						}),
					),
					_ if !volume.is_mounted => (
						Target::Disabled("Unmounted"),
						Some(Status {
							glyph: "eject",
							tooltip: "Unmounted",
						}),
					),
					Ok(slug) => (
						Target::Browse(SdPath::Physical {
							device_slug: slug.to_owned(),
							path: volume.mount_point.clone(),
						}),
						None,
					),
					Err(why) => (Target::Disabled(why), None),
				};
				let mut row = Row::new(
					format!("volume:{}", volume.id),
					volume.name.clone(),
					Mark::Art(volume_art(volume)),
					target,
				);
				if status.is_some() {
					row.tone = Tone::Muted;
					row.status = status;
				}
				row
			})
			.collect()
	}

	/// One row per tag, in the color the daemon gives it. Browsing a tag has
	/// no route in the native client yet.
	fn tag_rows(&self) -> Vec<Row> {
		self.tags
			.iter()
			.map(|tag| {
				Row::new(
					format!("tag:{}", tag.id),
					tag.name.clone(),
					Mark::Dot(tag_color(tag.color.as_deref())),
					Target::Disabled(NOT_YET),
				)
			})
			.collect()
	}
}

/// `sourceIcon()` (`components/Sources/sourceIcon.ts`) by the data the wire
/// mirror carries. The mirror has no `form_factor`, so a local filesystem
/// source gets the drive and the rest the database.
fn source_art(source: &SourceInfo) -> &'static str {
	if source.volume_uuid.is_some() || source.root.is_some() {
		"HDD"
	} else {
		"Database"
	}
}

/// Device art by operating system (`ts-client/src/deviceIcons.ts`, the part
/// that needs no hardware model).
fn device_art(os: OperatingSystem) -> &'static str {
	match os {
		OperatingSystem::MacOS => "Laptop",
		OperatingSystem::Windows | OperatingSystem::Linux => "PC",
		OperatingSystem::IOs | OperatingSystem::Android => "Mobile",
		OperatingSystem::Other => "Server",
	}
}

/// Volume art: a drive, the hard disk art for a spinning disk, and the
/// network art for a mount over the network.
fn volume_art(volume: &Volume) -> &'static str {
	if volume.mount_type == MountType::Network {
		return "Server";
	}
	match volume.disk_type {
		DiskType::HDD => "HDD",
		_ => "Drive",
	}
}

/// A drive or share a person would look for: one the library tracks, or one
/// mounted as external, a network share or under `/Volumes`. The system's own
/// volumes and hidden mounts are left out.
fn is_users_volume(volume: &Volume) -> bool {
	let hidden = volume
		.mount_point
		.components()
		.any(|part| part.as_os_str().to_string_lossy().starts_with('.'));
	if hidden || volume.name.starts_with("com.apple.") {
		return false;
	}
	volume.is_tracked
		|| volume.mount_point.starts_with("/Volumes")
		|| matches!(volume.mount_type, MountType::External | MountType::Network)
}

/// A tag's `#RRGGBB`, or React's fallback (`TagDot`, R-SB-19).
pub fn tag_color(color: Option<&str>) -> u32 {
	color
		.map(|color| color.trim_start_matches('#'))
		.filter(|hex| hex.len() == 6)
		.and_then(|hex| u32::from_str_radix(hex, 16).ok())
		.unwrap_or(crate::layout::TAG_FALLBACK_COLOR)
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::local;
	use sd_native_services::wire::VolumeType;

	use super::*;

	fn id(n: u128) -> Uuid {
		Uuid::from_u128(n)
	}

	fn device(n: u128, name: &str, current: bool, online: bool) -> Device {
		Device {
			id: id(n),
			name: name.into(),
			slug: name.to_lowercase(),
			os: OperatingSystem::MacOS,
			hardware_model: None,
			is_online: online,
			is_current: current,
			is_paired: !current,
			is_connected: online,
		}
	}

	fn folder(name: &str, path: &str) -> SystemFolder {
		SystemFolder {
			name: name.into(),
			path: path.into(),
			sd_path: SdPath::Physical {
				device_slug: "mac".into(),
				path: path.into(),
			},
		}
	}

	fn source(n: u128, root: Option<&str>, attached: bool) -> SourceInfo {
		SourceInfo {
			id: id(n),
			name: format!("Source {n}"),
			data_type: "file".into(),
			adapter_id: None,
			item_count: 0,
			status: "idle".into(),
			root: root.map(str::to_owned),
			volume_uuid: None,
			attached,
			device_id: None,
		}
	}

	fn volume(n: u128, mounted: bool, locked: bool) -> Volume {
		Volume {
			id: id(n),
			device_id: id(1),
			name: format!("Volume {n}"),
			is_tracked: true,
			mount_point: format!("/Volumes/V{n}").into(),
			volume_type: VolumeType::External,
			mount_type: MountType::External,
			disk_type: DiskType::SSD,
			total_capacity: 0,
			available_space: 0,
			is_read_only: false,
			is_mounted: mounted,
			locked,
		}
	}

	fn data() -> SidebarData {
		SidebarData {
			system_folders: vec![
				folder("Home", "/Users/me"),
				folder("Documents", "/Users/me/Documents"),
			],
			sources: vec![
				source(10, Some("/Users/me/Photos"), true),
				source(11, Some("/Volumes/Gone"), false),
				source(12, None, true),
			],
			devices: vec![
				device(1, "Mac", true, true),
				device(2, "Phone", false, false),
			],
			volumes: vec![
				volume(20, true, false),
				volume(21, false, false),
				volume(22, true, true),
			],
			tags: vec![
				Tag {
					id: id(30),
					path: "red".into(),
					name: "Red".into(),
					color: Some("#EF4444".into()),
					icon: None,
				},
				Tag {
					id: id(31),
					path: "plain".into(),
					name: "Plain".into(),
					color: None,
					icon: None,
				},
			],
		}
	}

	fn section<'a>(sections: &'a [Section], id: &str) -> &'a Section {
		sections
			.iter()
			.find(|section| section.id == id)
			.unwrap_or_else(|| panic!("no section {id}"))
	}

	#[test]
	fn rows_with_no_route_are_not_shown() {
		assert!(SidebarData::default().sections().is_empty());
		let sections = data().sections();
		let labels: Vec<_> = section(&sections, "destinations")
			.rows
			.iter()
			.map(|row| row.label.as_str())
			.collect();
		assert_eq!(labels, ["Home"]);
		assert!(sections
			.iter()
			.flat_map(|section| &section.rows)
			.all(|row| row.target != Target::Disabled(NOT_YET)));
	}

	#[test]
	fn home_browses_the_home_folder() {
		let sections = data().sections();
		let rows = &section(&sections, "destinations").rows;
		assert_eq!(
			rows[0].target,
			Target::Browse(SdPath::Physical {
				device_slug: "mac".into(),
				path: "/Users/me".into()
			})
		);
	}

	#[test]
	fn sections_come_in_order_and_empty_ones_are_left_out() {
		let ids: Vec<_> = data().sections().iter().map(|section| section.id).collect();
		assert_eq!(
			ids,
			["destinations", "places", "locations", "devices", "volumes"]
		);
		let ids: Vec<_> = SidebarData {
			tags: data().tags,
			..SidebarData::default()
		}
		.sections()
		.iter()
		.map(|section| section.id)
		.collect();
		assert!(ids.is_empty());
	}

	#[test]
	fn places_use_home_and_folder_art() {
		let sections = data().sections();
		let marks: Vec<_> = section(&sections, "places")
			.rows
			.iter()
			.map(|row| row.mark.clone())
			.collect();
		assert_eq!(marks, [Mark::Art("Home"), Mark::Art("Folder")]);
	}

	#[test]
	fn locations_browse_their_root_on_this_device() {
		let sections = data().sections();
		let rows = &section(&sections, "locations").rows;
		assert_eq!(
			rows[0].target,
			Target::Browse(SdPath::Physical {
				device_slug: "mac".into(),
				path: "/Users/me/Photos".into()
			})
		);
		// Unattached: muted, Offline, not clickable.
		assert_eq!(rows[1].target, Target::Disabled("Offline"));
		assert_eq!(rows[1].tone, Tone::Muted);
		assert_eq!(rows[1].status.map(|status| status.glyph), Some("plugs"));
		// No root: nowhere to go, so no row.
		assert_eq!(rows.len(), 2);
	}

	#[test]
	fn devices_browse_from_their_root_unless_offline() {
		let sections = data().sections();
		let rows = &section(&sections, "devices").rows;
		assert_eq!(
			rows[0].target,
			Target::Browse(SdPath::Physical {
				device_slug: "mac".into(),
				path: "/".into()
			})
		);
		assert_eq!(rows[1].target, Target::Disabled("Offline"));
		assert_eq!(rows[1].tone, Tone::Muted);
	}

	#[test]
	fn volumes_browse_their_mount_point() {
		let sections = data().sections();
		let rows = &section(&sections, "volumes").rows;
		assert_eq!(
			rows[0].target,
			Target::Browse(SdPath::Physical {
				device_slug: "mac".into(),
				path: "/Volumes/V20".into()
			})
		);
		assert_eq!(rows[1].target, Target::Disabled("Unmounted"));
		assert_eq!(rows[1].status.map(|status| status.glyph), Some("eject"));
		assert_eq!(rows[2].target, Target::Disabled("Locked"));
		assert_eq!(rows[2].status.map(|status| status.glyph), Some("lock"));
	}

	#[test]
	fn a_volume_on_an_unknown_device_waits_for_its_device() {
		let mut data = data();
		data.volumes[0].device_id = id(3);
		data.volumes.push(volume(23, true, false));
		let target = |data: &SidebarData, row: usize| {
			section(&data.sections(), "volumes").rows[row]
				.target
				.clone()
		};
		// This Mac is in the list, and is not what the volume is on.
		assert_eq!(target(&data, 0), Target::Disabled(UNKNOWN_DEVICE));
		// This Mac's own volume still works.
		let own = Target::Browse(SdPath::Physical {
			device_slug: "mac".into(),
			path: "/Volumes/V23".into(),
		});
		assert_eq!(target(&data, 3), own);

		// The device arrives.
		data.devices.push(device(3, "Laptop", false, true));
		assert_eq!(
			target(&data, 0),
			Target::Browse(SdPath::Physical {
				device_slug: "laptop".into(),
				path: "/Volumes/V20".into()
			})
		);
		assert_eq!(target(&data, 3), own);
	}

	#[test]
	fn a_replicated_location_browses_its_own_device_or_nothing() {
		let mut data = data();
		data.sources[0].device_id = Some(id(3));
		let target = |data: &SidebarData| {
			section(&data.sections(), "locations").rows[0]
				.target
				.clone()
		};
		assert_eq!(target(&data), Target::Disabled(UNKNOWN_DEVICE));
		data.devices.push(device(3, "Laptop", false, true));
		assert_eq!(
			target(&data),
			Target::Browse(SdPath::Physical {
				device_slug: "laptop".into(),
				path: "/Users/me/Photos".into()
			})
		);
	}

	/// The volume, location and device rows of device 3, then of this one.
	fn rows_of_3_and_this(data: &SidebarData) -> ([Target; 3], [Target; 3]) {
		let sections = data.sections();
		let target = |section_id: &str, row_id: String| {
			let rows = &section(&sections, section_id).rows;
			let row = rows.iter().find(|row| row.id == row_id);
			row.expect("the row is listed").target.clone()
		};
		let rows = |volume, source, device| {
			[
				target("volumes", format!("volume:{}", id(volume))),
				target("locations", format!("source:{}", id(source))),
				target("devices", format!("device:{}", id(device))),
			]
		};
		(rows(23, 13, 3), rows(20, 10, 1))
	}

	/// Where those rows go when their device's slug is `slug`.
	fn browse(slug: &str, volume: &str, root: &str) -> [Target; 3] {
		[volume, root, "/"].map(|path| {
			Target::Browse(SdPath::Physical {
				device_slug: slug.into(),
				path: path.into(),
			})
		})
	}

	fn browse_this() -> [Target; 3] {
		browse("mac", "/Volumes/V20", "/Users/me/Photos")
	}

	fn browse_3(slug: &str) -> [Target; 3] {
		browse(slug, "/Volumes/V23", "/Users/me/Work")
	}

	/// `data`, with device 3 online under `slug`, a volume and a location on it.
	fn data_with_3(slug: &str) -> SidebarData {
		let mut data = data();
		data.devices.push(Device {
			slug: slug.into(),
			..device(3, "Mac", false, true)
		});
		data.volumes.push(Volume {
			device_id: id(3),
			..volume(23, true, false)
		});
		data.sources.push(SourceInfo {
			device_id: Some(id(3)),
			..source(13, Some("/Users/me/Work"), true)
		});
		data
	}

	#[test]
	fn a_device_with_this_devices_slug_is_disabled_until_it_changes() {
		let mut data = data_with_3("mac");
		// The device list alone tells.
		data.system_folders.clear();
		let disabled = [READS_AS_THIS_DEVICE; 3].map(Target::Disabled);
		assert_eq!(rows_of_3_and_this(&data), (disabled.clone(), browse_this()));
		// Whichever is listed first.
		data.devices.reverse();
		assert_eq!(rows_of_3_and_this(&data), (disabled, browse_this()));

		data.devices[0].slug = "mac-2".into();
		assert_eq!(
			rows_of_3_and_this(&data),
			(browse_3("mac-2"), browse_this())
		);
	}

	#[test]
	fn this_devices_replicated_location_works_during_a_collision() {
		let mut data = data_with_3("mac");
		data.sources[0].device_id = Some(id(1));
		assert_eq!(rows_of_3_and_this(&data).1, browse_this());
	}

	#[test]
	fn two_other_devices_with_one_slug_are_disabled_until_one_leaves() {
		let mut data = data_with_3("laptop");
		data.devices.push(device(4, "Laptop", false, true));
		let disabled = [READS_AS_ANOTHER_DEVICE; 3].map(Target::Disabled);
		assert_eq!(rows_of_3_and_this(&data), (disabled.clone(), browse_this()));
		let device_4 = |data: &SidebarData| section(&data.sections(), "devices").rows[3].clone();
		assert_eq!(device_4(&data).target, disabled[0]);

		// Offline, it still answers to the slug.
		data.devices[3].is_online = false;
		assert_eq!(rows_of_3_and_this(&data).0, disabled);

		data.devices.pop();
		assert_eq!(
			rows_of_3_and_this(&data),
			(browse_3("laptop"), browse_this())
		);
	}

	#[test]
	fn a_device_called_local_does_not_read_as_this_one() {
		let disabled = [READS_AS_THIS_DEVICE; 3].map(Target::Disabled);
		assert_eq!(
			rows_of_3_and_this(&data_with_3("local")),
			(disabled, browse_this())
		);
	}

	/// Core still takes "mac" for this device, whatever the library lists.
	#[test]
	fn a_device_with_the_slug_core_gives_this_one_is_disabled() {
		let mut data = data_with_3("mac");
		data.devices[0].slug = "mac-2".into();
		let disabled = [READS_AS_THIS_DEVICE; 3].map(Target::Disabled);
		let own = browse("mac-2", "/Volumes/V20", "/Users/me/Photos");
		assert_eq!(rows_of_3_and_this(&data), (disabled, own));
	}

	#[test]
	fn until_this_device_is_known_no_row_guesses_it() {
		let mut data = data_with_3("mac");
		data.devices.remove(0);
		let sections = data.sections();
		for (id, why) in [
			("volumes", UNKNOWN_THIS_DEVICE),
			("locations", UNKNOWN_THIS_DEVICE),
			("devices", UNKNOWN_THIS_DEVICE),
		] {
			let row = section(&sections, id).rows.last().unwrap();
			assert_eq!(row.target, Target::Disabled(why), "{id}");
		}
		// This device's own rows wait too.
		for id in ["volumes", "locations"] {
			let row = &section(&sections, id).rows[0];
			assert_eq!(row.target, Target::Disabled(UNKNOWN_DEVICE), "{id}");
		}
	}

	#[test]
	fn tags_carry_their_color_or_the_fallback() {
		let rows = data().tag_rows();
		assert_eq!(rows[0].mark, Mark::Dot(0xEF4444));
		assert_eq!(rows[1].mark, Mark::Dot(0x3B82F6));
		assert_eq!(tag_color(Some("not a color")), 0x3B82F6);
		assert_eq!(tag_color(Some("#10b981")), 0x10B981);
	}

	#[test]
	fn a_row_is_active_only_at_its_exact_folder() {
		let sections = data().sections();
		let home = &section(&sections, "places").rows[0];
		assert!(home.is_active(Some(&SdPath::Physical {
			device_slug: "mac".into(),
			path: "/Users/me/".into()
		})));
		assert!(!home.is_active(Some(&SdPath::Physical {
			device_slug: "mac".into(),
			path: "/Users/me/Documents".into()
		})));
		assert!(!home.is_active(Some(&local("/Users/me"))));
		assert!(!home.is_active(None));
		let offline = &section(&sections, "locations").rows[1];
		assert!(!offline.is_active(Some(&local("/"))));
	}

	#[test]
	fn mounted_drives_show_and_system_volumes_do_not() {
		let drive = |n: u128, mount: &str, mount_type, is_tracked| Volume {
			mount_point: mount.into(),
			mount_type,
			is_tracked,
			..volume(n, true, false)
		};
		let mut data = data();
		data.volumes = vec![
			drive(40, "/Volumes/Stick", MountType::External, false),
			drive(41, "/", MountType::System, false),
			drive(42, "/private/var/vm", MountType::System, false),
			drive(43, "/Volumes/.timemachine/x", MountType::External, false),
			drive(44, "/mnt/share", MountType::Network, false),
		];
		let sections = data.sections();
		let rows = &section(&sections, "volumes").rows;
		let names: Vec<_> = rows.iter().map(|row| row.label.as_str()).collect();
		assert_eq!(names, ["Volume 40", "Volume 44"]);
		assert!(matches!(rows[0].target, Target::Browse(_)));
	}
}
