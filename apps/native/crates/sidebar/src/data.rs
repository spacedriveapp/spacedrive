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

	fn device_slug(&self, id: Uuid) -> Option<&str> {
		self.devices
			.iter()
			.find(|device| device.id == id)
			.map(|device| device.slug.as_str())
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
					None => here,
				};
				let target = match (&source.root, slug) {
					(Some(root), Some(slug)) if source.attached => {
						Target::Browse(SdPath::Physical {
							device_slug: slug.to_owned(),
							path: PathBuf::from(root),
						})
					}
					(_, _) if !source.attached => Target::Disabled("Offline"),
					(Some(_), None) => Target::Disabled(UNKNOWN_DEVICE),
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
	/// cannot be browsed.
	fn device_rows(&self) -> Vec<Row> {
		self.devices
			.iter()
			.map(|device| {
				let reachable = device.is_current || device.is_online;
				let target = if reachable {
					Target::Browse(SdPath::Physical {
						device_slug: device.slug.clone(),
						path: PathBuf::from("/"),
					})
				} else {
					Target::Disabled("Offline")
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

	/// Tracked volumes browse their mount point on their device. One whose
	/// device is not listed is disabled until a reload brings the device: it
	/// must never borrow this device's slug, which would show this device's
	/// files as the volume's.
	fn volume_rows(&self) -> Vec<Row> {
		self.volumes
			.iter()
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
					Some(slug) => (
						Target::Browse(SdPath::Physical {
							device_slug: slug.to_owned(),
							path: volume.mount_point.clone(),
						}),
						None,
					),
					None => (Target::Disabled(UNKNOWN_DEVICE), None),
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
	fn an_empty_library_still_shows_the_destinations() {
		let sections = SidebarData::default().sections();
		assert_eq!(sections.len(), 1);
		let labels: Vec<_> = sections[0]
			.rows
			.iter()
			.map(|row| row.label.as_str())
			.collect();
		assert_eq!(
			labels,
			[
				"Home",
				"Recents",
				"Screenshots",
				"Videos",
				"Storage",
				"Protection",
				"Trash"
			]
		);
		assert!(sections[0].rows.iter().all(Row::is_disabled));
	}

	#[test]
	fn home_browses_the_home_folder_and_the_rest_wait_for_routes() {
		let sections = data().sections();
		let rows = &section(&sections, "destinations").rows;
		assert_eq!(
			rows[0].target,
			Target::Browse(SdPath::Physical {
				device_slug: "mac".into(),
				path: "/Users/me".into()
			})
		);
		assert!(rows[1..]
			.iter()
			.all(|row| row.target == Target::Disabled(NOT_YET)));
	}

	#[test]
	fn sections_come_in_order_and_empty_ones_are_left_out() {
		let ids: Vec<_> = data().sections().iter().map(|section| section.id).collect();
		assert_eq!(
			ids,
			[
				"destinations",
				"places",
				"locations",
				"devices",
				"volumes",
				"tags"
			]
		);
		let ids: Vec<_> = SidebarData {
			tags: data().tags,
			..SidebarData::default()
		}
		.sections()
		.iter()
		.map(|section| section.id)
		.collect();
		assert_eq!(ids, ["destinations", "tags"]);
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
		// No root: nowhere to go.
		assert_eq!(rows[2].target, Target::Disabled(NOT_YET));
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

	#[test]
	fn tags_carry_their_color_or_the_fallback() {
		let sections = data().sections();
		let rows = &section(&sections, "tags").rows;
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
		let disabled = &section(&sections, "destinations").rows[1];
		assert!(!disabled.is_active(Some(&local("/"))));
	}
}
