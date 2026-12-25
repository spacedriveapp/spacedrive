//! The path pill's pieces, React's `PathBar` (`routes/explorer/components/PathBar.tsx:709-993`):
//! the breadcrumb segments of a path, and the widths the pill takes.

use std::path::{Component, PathBuf};

use sd_native_services::wire::SdPath;

/// One clickable piece of the path: its label, and the place it goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
	pub name: String,
	pub path: SdPath,
}

/// The segments from the root to `path`, the last being the folder itself.
pub fn segments(path: &SdPath) -> Vec<Segment> {
	match path {
		SdPath::Physical { device_slug, path } => {
			let mut walked = PathBuf::new();
			let mut out = Vec::new();
			for component in path.components() {
				walked.push(component.as_os_str());
				let name = match component {
					Component::RootDir => "/".to_owned(),
					other => other.as_os_str().to_string_lossy().into_owned(),
				};
				out.push(Segment {
					name,
					path: SdPath::Physical {
						device_slug: device_slug.clone(),
						path: walked.clone(),
					},
				});
			}
			out
		}
		SdPath::Cloud {
			service,
			identifier,
			path,
		} => {
			let mut walked = String::new();
			let mut out = Vec::new();
			for part in path.split('/').filter(|part| !part.is_empty()) {
				walked.push('/');
				walked.push_str(part);
				out.push(Segment {
					name: part.to_owned(),
					path: SdPath::Cloud {
						service: service.clone(),
						identifier: identifier.clone(),
						path: walked.clone(),
					},
				});
			}
			out
		}
		other => vec![Segment {
			name: other.to_string(),
			path: other.clone(),
		}],
	}
}

/// What the collapsed pill shows: the folder's own name.
pub fn current_dir(segments: &[Segment]) -> &str {
	segments.last().map_or("", |segment| segment.name.as_str())
}

/// The widest the pill grows (`Math.min(…, 600)`, `PathBar.tsx:833-856`).
const MAX_WIDTH: f32 = 600.0;
/// The pill's padding, icon and border, as React's formulas count them (`+ 70`).
const CHROME: f32 = 70.0;

/// `currentDir.length * 8.5 + 70`.
pub fn collapsed_width(segments: &[Segment]) -> f32 {
	current_dir(segments).chars().count() as f32 * 8.5 + CHROME
}

/// `Math.min(sum(name.length * 6.5) + (n - 1) * 16 + 70, 600)`.
pub fn breadcrumbs_width(segments: &[Segment]) -> f32 {
	let names: f32 = segments
		.iter()
		.map(|segment| segment.name.chars().count() as f32 * 6.5)
		.sum();
	let separators = segments.len().saturating_sub(1) as f32 * 16.0;
	(names + separators + CHROME).min(MAX_WIDTH)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn local(path: &str) -> SdPath {
		SdPath::Physical {
			device_slug: "laptop".into(),
			path: path.into(),
		}
	}

	#[test]
	fn splits_a_path_from_the_root() {
		let found = segments(&local("/Users/demo/Documents"));
		let names: Vec<_> = found.iter().map(|s| s.name.as_str()).collect();
		assert_eq!(names, ["/", "Users", "demo", "Documents"]);
		assert_eq!(found[0].path, local("/"));
		assert_eq!(found[2].path, local("/Users/demo"));
		assert_eq!(found[3].path, local("/Users/demo/Documents"));
		assert_eq!(current_dir(&found), "Documents");
	}

	#[test]
	fn the_root_is_one_segment() {
		let found = segments(&local("/"));
		assert_eq!(found.len(), 1);
		assert_eq!(current_dir(&found), "/");
	}

	#[test]
	fn cloud_paths_split_on_slashes() {
		let found = segments(&SdPath::Cloud {
			service: "s3".into(),
			identifier: "bucket".into(),
			path: "/a/b".into(),
		});
		assert_eq!(found.len(), 2);
		assert_eq!(found[0].name, "a");
		assert_eq!(
			found[1].path,
			SdPath::Cloud {
				service: "s3".into(),
				identifier: "bucket".into(),
				path: "/a/b".into(),
			}
		);
	}

	#[test]
	fn widths_follow_react() {
		let found = segments(&local("/Users/demo"));
		// "demo": 4 * 8.5 + 70.
		assert_eq!(collapsed_width(&found), 104.0);
		// ("/" + "Users" + "demo") = 10 chars * 6.5, two separators, + 70.
		assert_eq!(breadcrumbs_width(&found), 65.0 + 32.0 + 70.0);
		let long = segments(&local(&format!("/{}", "x".repeat(200))));
		assert_eq!(breadcrumbs_width(&long), 600.0);
	}
}
