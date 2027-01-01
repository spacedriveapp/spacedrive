//! How the copy checks spell a local path before they look at it.
//!
//! A path reaches `files.copy` as the client wrote it: with a trailing
//! separator, with `/` mixed into a Windows path, or in the verbatim `\\?\`
//! form that `canonicalize` returns on Windows. Windows reads `/` as a
//! separator in an ordinary path but not in a verbatim one, so
//! `\\?\C:\a\foo/` names an entry called `foo/` that does not exist. Every
//! check normalizes first, so the existence check, the cycle check and the
//! job all see the same folder.

use std::{
	ffi::OsStr,
	path::{Component, Path, PathBuf, Prefix},
};

use unicode_normalization::UnicodeNormalization;

use super::input::FileCopyInput;
use crate::domain::addressing::SdPath;

/// The path without trailing or repeated separators. On Windows, `/` also
/// counts as a separator in a verbatim path.
pub(super) fn normalize(path: &Path) -> PathBuf {
	if cfg!(windows) {
		if let Some(text) = path.to_str() {
			return PathBuf::from(windows_spelling(text));
		}
	}
	path.components().collect()
}

/// Normalize the sources on this device, in place. Paths on another device
/// follow that device's rules, so they are left as they are. The destination
/// keeps its spelling, because a trailing separator there tells a transfer
/// that it names a folder; the checks normalize their own copy of it.
pub(super) fn normalize_sources(input: &mut FileCopyInput) {
	for source in &mut input.sources.paths {
		if source.as_local_path().is_none() {
			continue;
		}
		if let SdPath::Physical { path, .. } = source {
			*path = normalize(path);
		}
	}
}

/// Whether the path as written ends in a separator, which says the client
/// means a folder even when none exists there yet. Read this before
/// normalizing, which drops the separator. On Windows `\` counts as well as
/// `/`, including after a verbatim prefix.
pub(super) fn names_a_folder(path: &Path) -> bool {
	ends_in_separator(path.as_os_str().as_encoded_bytes(), cfg!(windows))
}

fn ends_in_separator(bytes: &[u8], windows: bool) -> bool {
	match bytes.last() {
		Some(b'/') => true,
		Some(b'\\') => windows,
		_ => false,
	}
}

/// The destination as this device's filesystem should see it: a local path
/// normalized, anything else as written, since another device or a cloud
/// service follows its own rules.
pub(super) fn local_destination(destination: &SdPath) -> SdPath {
	match destination {
		SdPath::Physical { device_slug, path } if destination.as_local_path().is_some() => {
			SdPath::Physical {
				device_slug: device_slug.clone(),
				path: normalize(path),
			}
		}
		other => other.clone(),
	}
}

/// A Windows path with every `/` read as `\`, runs of separators collapsed
/// and trailing separators dropped, keeping a root such as `C:\` or the
/// `\\?\` and `\\` prefixes intact. Pure string work, so it is tested on
/// every platform.
fn windows_spelling(text: &str) -> String {
	const VERBATIM: &str = r"\\?\";
	let (prefix, rest) = if let Some(rest) = text.strip_prefix(VERBATIM) {
		(VERBATIM, rest)
	} else if text.starts_with(r"\\") || text.starts_with("//") {
		(r"\\", &text[2..])
	} else {
		("", text)
	};

	let mut out = String::with_capacity(text.len());
	out.push_str(prefix);
	for ch in rest.chars() {
		let ch = if ch == '/' { '\\' } else { ch };
		if ch == '\\' && out.len() > prefix.len() && out.ends_with('\\') {
			continue;
		}
		out.push(ch);
	}
	// Keep a lone `\` and a drive root such as `C:\`.
	while out.len() > prefix.len() + 1
		&& out.ends_with('\\')
		&& !out[..out.len() - 1].ends_with(':')
	{
		out.pop();
	}
	out
}

/// Whether `path` is `ancestor` or sits beneath it, compared by component so
/// `/a/foobar` is not inside `/a/foo`. On Windows, names compare without
/// regard to case and a verbatim prefix matches its plain form.
pub(super) fn is_within(path: &Path, ancestor: &Path) -> bool {
	within(path, ancestor, cfg!(windows))
}

/// Folding case can refuse a copy between two folders that differ only in
/// case inside a case-sensitive NTFS directory. That errs toward refusing,
/// which is the safe side for a cycle check.
fn within(path: &Path, ancestor: &Path, fold_case: bool) -> bool {
	let mut ours = path.components();
	ancestor.components().all(|theirs| {
		ours.next()
			.is_some_and(|ours| same_component(theirs, ours, fold_case))
	})
}

fn same_component(a: Component<'_>, b: Component<'_>, fold_case: bool) -> bool {
	match (a, b) {
		(Component::Prefix(a), Component::Prefix(b)) => same_prefix(a.kind(), b.kind(), fold_case),
		(Component::Normal(a), Component::Normal(b)) => same_name(a, b, fold_case),
		(a, b) => a == b,
	}
}

fn same_prefix(a: Prefix<'_>, b: Prefix<'_>, fold_case: bool) -> bool {
	use Prefix::{Disk, VerbatimDisk, VerbatimUNC, UNC};
	match (a, b) {
		(Disk(a) | VerbatimDisk(a), Disk(b) | VerbatimDisk(b)) => a.eq_ignore_ascii_case(&b),
		(
			UNC(server_a, share_a) | VerbatimUNC(server_a, share_a),
			UNC(server_b, share_b) | VerbatimUNC(server_b, share_b),
		) => same_name(server_a, server_b, fold_case) && same_name(share_a, share_b, fold_case),
		(a, b) => a == b,
	}
}

fn same_name(a: &OsStr, b: &OsStr, fold_case: bool) -> bool {
	if !fold_case {
		return a == b;
	}
	match (a.to_str(), b.to_str()) {
		(Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
		_ => a == b,
	}
}

/// A name or path without regard to case or Unicode form, to find names that
/// a volume may take for one. Only the volume knows whether it does, so equal
/// answers still need their file numbers compared. Neither case is enough
/// alone: only upper case joins `ß` with `SS`, and only lower case joins `ẞ`
/// with `ß`, so lower case comes first and last.
pub(super) fn folded(name: &OsStr) -> String {
	let name: String = name.to_string_lossy().nfd().collect();
	name.to_lowercase()
		.to_uppercase()
		.to_lowercase()
		.nfd()
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::path::MAIN_SEPARATOR_STR;

	fn root() -> PathBuf {
		PathBuf::from(MAIN_SEPARATOR_STR)
	}

	#[test]
	fn a_verbatim_path_with_a_slash_suffix_reads_the_slash_as_a_separator() {
		// The exact failing CI input: a canonical temp dir plus `/`.
		assert_eq!(
			windows_spelling(r"\\?\C:\Users\runner\Temp\.tmp286mkn\foo/"),
			r"\\?\C:\Users\runner\Temp\.tmp286mkn\foo"
		);
		assert_eq!(
			windows_spelling(r"\\?\C:\Users\runner\Temp\.tmp286mkn\foo/sub"),
			r"\\?\C:\Users\runner\Temp\.tmp286mkn\foo\sub"
		);
	}

	#[test]
	fn a_verbatim_path_with_a_trailing_backslash_drops_it() {
		assert_eq!(windows_spelling(r"\\?\C:\a\foo\"), r"\\?\C:\a\foo");
		assert_eq!(windows_spelling(r"\\?\C:\a\foo\\/"), r"\\?\C:\a\foo");
	}

	#[test]
	fn mixed_separators_and_runs_collapse_in_a_plain_windows_path() {
		assert_eq!(windows_spelling(r"C:\a/b\\c//"), r"C:\a\b\c");
		assert_eq!(windows_spelling("C:/a/foo/"), r"C:\a\foo");
		assert_eq!(windows_spelling(r"foo\"), "foo");
	}

	#[test]
	fn a_windows_root_keeps_its_separator() {
		assert_eq!(windows_spelling(r"C:\"), r"C:\");
		assert_eq!(windows_spelling("C:/"), r"C:\");
		assert_eq!(windows_spelling(r"\\?\C:\"), r"\\?\C:\");
		assert_eq!(windows_spelling(r"\"), r"\");
	}

	#[test]
	fn unc_prefixes_survive_normalization() {
		assert_eq!(
			windows_spelling(r"\\server\share\dir\"),
			r"\\server\share\dir"
		);
		assert_eq!(
			windows_spelling("//server/share/dir/"),
			r"\\server\share\dir"
		);
		assert_eq!(
			windows_spelling(r"\\?\UNC\server\share\dir/"),
			r"\\?\UNC\server\share\dir"
		);
	}

	#[test]
	fn a_verbatim_destination_with_either_suffix_normalizes_to_the_folder() {
		for written in [
			r"\\?\C:\Users\runner\Temp\.tmp\dst/",
			r"\\?\C:\Users\runner\Temp\.tmp\dst\",
		] {
			assert_eq!(
				windows_spelling(written),
				r"\\?\C:\Users\runner\Temp\.tmp\dst",
				"{written}"
			);
		}
	}

	#[test]
	fn folding_joins_case_and_unicode_form_only() {
		let fold = |name: &str| folded(OsStr::new(name));
		for (a, b) in [
			("\u{e9}.txt", "e\u{301}.txt"),
			("\u{c9}.TXT", "e\u{301}.txt"),
			("stra\u{df}e", "STRASSE"),
			("stra\u{df}e", "stra\u{1e9e}e"),
			("STRA\u{1e9e}E", "strasse"),
			("\u{3b1}\u{3c2}", "\u{391}\u{3a3}"),
		] {
			assert_eq!(fold(a), fold(b), "{a} and {b}");
		}
		assert_ne!(fold("\u{e9}.txt"), fold("e.txt"));
	}

	#[test]
	fn a_trailing_separator_names_a_folder() {
		assert!(ends_in_separator(br"\\?\C:\a\dst/", true));
		assert!(ends_in_separator(br"\\?\C:\a\dst\", true));
		assert!(!ends_in_separator(br"\\?\C:\a\dst", true));
		assert!(ends_in_separator(b"/a/dst/", false));
		// Off Windows `\` is an ordinary character in a name.
		assert!(!ends_in_separator(br"/a/dst\", false));
		assert!(!ends_in_separator(b"", false));
		assert!(names_a_folder(&root().join("a").join("")));
		assert!(!names_a_folder(&root().join("a")));
	}

	#[test]
	fn a_remote_destination_keeps_its_spelling() {
		let remote = SdPath::physical("another-device".into(), "/remote/dst/");
		assert_eq!(local_destination(&remote), remote);
		let local = SdPath::local(root().join("a").join("dst").join(""));
		assert_eq!(
			local_destination(&local).as_local_path(),
			Some(root().join("a").join("dst").as_path())
		);
	}

	#[test]
	fn a_trailing_native_separator_is_dropped() {
		let foo = root().join("a").join("foo");
		// Joining an empty name appends the platform separator.
		assert_eq!(normalize(&foo.join("")), foo);
		assert_eq!(normalize(&foo), foo);
		assert_eq!(normalize(&root()), root());
	}

	#[test]
	fn containment_is_by_component_not_by_prefix() {
		let a = root().join("a");
		let foo = a.join("foo");
		assert!(is_within(&foo, &foo));
		assert!(is_within(&foo.join("sub"), &foo));
		assert!(!is_within(&a.join("foobar"), &foo));
		assert!(!is_within(&a.join("foobar").join("x"), &foo));
		assert!(!is_within(&a, &foo));
	}

	#[test]
	fn folding_case_matches_names_that_differ_only_in_case() {
		let a = root().join("a");
		let upper = a.join("FOO").join("sub");
		assert!(within(&upper, &a.join("foo"), true));
		assert!(!within(&upper, &a.join("foo"), false));
		assert!(!within(&a.join("FOOBAR"), &a.join("foo"), true));
	}

	#[cfg(windows)]
	#[test]
	fn a_verbatim_path_matches_its_plain_form_on_windows() {
		assert!(is_within(
			Path::new(r"\\?\C:\Users\A\foo\sub"),
			Path::new(r"c:\users\a\FOO")
		));
		assert!(!is_within(
			Path::new(r"\\?\C:\a\foobar"),
			Path::new(r"C:\a\foo")
		));
		assert_eq!(
			normalize(Path::new(r"\\?\C:\a\foo/")),
			Path::new(r"\\?\C:\a\foo")
		);
		assert_eq!(
			normalize(Path::new(r"\\?\C:\a\foo\")),
			Path::new(r"\\?\C:\a\foo")
		);
	}
}
