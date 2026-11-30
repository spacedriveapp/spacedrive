//! Parsers for the NUL-separated output of the git commands capture runs.
//!
//! Every listing is read with `-z`, so names with spaces, newlines, leading
//! dashes or bytes that are not UTF-8 come through exactly.

use super::record::{LinkedWorktree, Oid, RepoPath};

/// The `git status` flags a recorded status corresponds to. Capture runs
/// with untracked files off and lists them separately, then records them in
/// the form these flags print.
pub const RECORDED_STATUS_ARGS: &[&str] = &[
	"status",
	"--porcelain=v2",
	"--branch",
	"--untracked-files=all",
	"--no-renames",
	"--ignore-submodules=dirty",
];

/// One parsed `git status --porcelain=v2 -z` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusRecord {
	Header(String),
	Changed(ChangedEntry),
	Unmerged(UnmergedEntry),
	Untracked(RepoPath),
	Ignored(RepoPath),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedEntry {
	/// Staged and unstaged status letters, `.` for unchanged.
	pub xy: [u8; 2],
	/// `N...` for a file, `S<c><m><u>` for a submodule.
	pub sub: String,
	pub mode_head: u32,
	pub mode_index: u32,
	pub mode_worktree: u32,
	pub oid_head: Oid,
	pub oid_index: Oid,
	pub path: RepoPath,
	/// The record exactly as git printed it.
	pub raw: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmergedEntry {
	pub xy: [u8; 2],
	pub sub: String,
	pub mode_worktree: u32,
	pub path: RepoPath,
	pub raw: Vec<u8>,
}

fn mode(text: &[u8]) -> Option<u32> {
	u32::from_str_radix(std::str::from_utf8(text).ok()?, 8).ok()
}

fn oid(text: &[u8]) -> Option<Oid> {
	Oid::parse(std::str::from_utf8(text).ok()?)
}

/// Splits off `n` space-separated fields; the remainder is the path.
fn fields(record: &[u8], n: usize) -> Option<(Vec<&[u8]>, &[u8])> {
	let mut parts = record.splitn(n + 1, |&b| b == b' ');
	let mut out = Vec::with_capacity(n);
	for _ in 0..n {
		out.push(parts.next()?);
	}
	Some((out, parts.next()?))
}

/// Parses the whole output of `git status --porcelain=v2 -z`.
pub fn parse_status(output: &[u8]) -> Result<Vec<StatusRecord>, String> {
	let mut records = output.split(|&b| b == 0).filter(|r| !r.is_empty());
	let mut out = Vec::new();
	while let Some(record) = records.next() {
		let bad = || {
			format!(
				"unexpected status record {:?}",
				String::from_utf8_lossy(record)
			)
		};
		match record.first() {
			Some(b'#') => out.push(StatusRecord::Header(
				String::from_utf8_lossy(record).into_owned(),
			)),
			Some(b'1') | Some(b'2') => {
				let renamed = record[0] == b'2';
				let n = if renamed { 9 } else { 8 };
				let (f, path) = fields(record, n).ok_or_else(bad)?;
				let xy: [u8; 2] = f[1].try_into().map_err(|_| bad())?;
				out.push(StatusRecord::Changed(ChangedEntry {
					xy,
					sub: String::from_utf8_lossy(f[2]).into_owned(),
					mode_head: mode(f[3]).ok_or_else(bad)?,
					mode_index: mode(f[4]).ok_or_else(bad)?,
					mode_worktree: mode(f[5]).ok_or_else(bad)?,
					oid_head: oid(f[6]).ok_or_else(bad)?,
					oid_index: oid(f[7]).ok_or_else(bad)?,
					path: RepoPath(path.to_vec()),
					raw: record.to_vec(),
				}));
				if renamed {
					records.next();
				}
			}
			Some(b'u') => {
				let (f, path) = fields(record, 10).ok_or_else(bad)?;
				let xy: [u8; 2] = f[1].try_into().map_err(|_| bad())?;
				out.push(StatusRecord::Unmerged(UnmergedEntry {
					xy,
					sub: String::from_utf8_lossy(f[2]).into_owned(),
					mode_worktree: mode(f[6]).ok_or_else(bad)?,
					path: RepoPath(path.to_vec()),
					raw: record.to_vec(),
				}));
			}
			Some(b'?') => out.push(StatusRecord::Untracked(RepoPath(
				record.get(2..).ok_or_else(bad)?.to_vec(),
			))),
			Some(b'!') => out.push(StatusRecord::Ignored(RepoPath(
				record.get(2..).ok_or_else(bad)?.to_vec(),
			))),
			_ => return Err(bad()),
		}
	}
	Ok(out)
}

/// The `# branch.*` headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchHeaders {
	pub oid: Option<Oid>,
	/// `None` when detached.
	pub head: Option<String>,
	pub upstream: Option<String>,
	pub ahead: u32,
	pub behind: u32,
}

pub fn branch_headers(records: &[StatusRecord]) -> BranchHeaders {
	let mut out = BranchHeaders::default();
	for record in records {
		let StatusRecord::Header(line) = record else {
			continue;
		};
		if let Some(v) = line.strip_prefix("# branch.oid ") {
			out.oid = Oid::parse(v);
		} else if let Some(v) = line.strip_prefix("# branch.head ") {
			out.head = (v != "(detached)").then(|| v.to_string());
		} else if let Some(v) = line.strip_prefix("# branch.upstream ") {
			out.upstream = Some(v.to_string());
		} else if let Some(v) = line.strip_prefix("# branch.ab ") {
			let mut parts = v.split(' ');
			out.ahead = parts
				.next()
				.and_then(|a| a.trim_start_matches('+').parse().ok())
				.unwrap_or(0);
			out.behind = parts
				.next()
				.and_then(|b| b.trim_start_matches('-').parse().ok())
				.unwrap_or(0);
		}
	}
	out
}

/// One record of `git diff-index --raw -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDiff {
	pub src_mode: u32,
	pub dst_mode: u32,
	pub dst_oid: Oid,
	pub status: u8,
	pub path: RepoPath,
}

pub fn parse_raw_diff(output: &[u8]) -> Result<Vec<RawDiff>, String> {
	let mut records = output.split(|&b| b == 0).filter(|r| !r.is_empty());
	let mut out = Vec::new();
	while let Some(meta) = records.next() {
		let bad = || format!("unexpected diff record {:?}", String::from_utf8_lossy(meta));
		let meta = meta.strip_prefix(b":").ok_or_else(bad)?;
		let parts: Vec<&[u8]> = meta.split(|&b| b == b' ').collect();
		if parts.len() < 5 {
			return Err(bad());
		}
		let status = *parts[4].first().ok_or_else(bad)?;
		let path = records.next().ok_or_else(bad)?;
		if matches!(status, b'R' | b'C') {
			records.next();
		}
		out.push(RawDiff {
			src_mode: mode(parts[0]).ok_or_else(bad)?,
			dst_mode: mode(parts[1]).ok_or_else(bad)?,
			dst_oid: oid(parts[3]).ok_or_else(bad)?,
			status,
			path: RepoPath(path.to_vec()),
		});
	}
	Ok(out)
}

/// One record of `git ls-files -s -z` or `-u -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedEntry {
	pub mode: u32,
	pub oid: Oid,
	pub stage: u8,
	pub path: RepoPath,
}

pub fn parse_staged(record: &[u8]) -> Option<StagedEntry> {
	let tab = record.iter().position(|&b| b == b'\t')?;
	let (meta, path) = (&record[..tab], &record[tab + 1..]);
	let mut parts = meta.split(|&b| b == b' ');
	Some(StagedEntry {
		mode: mode(parts.next()?)?,
		oid: oid(parts.next()?)?,
		stage: std::str::from_utf8(parts.next()?).ok()?.parse().ok()?,
		path: RepoPath(path.to_vec()),
	})
}

pub fn parse_staged_list(output: &[u8]) -> Vec<StagedEntry> {
	output
		.split(|&b| b == 0)
		.filter(|r| !r.is_empty())
		.filter_map(parse_staged)
		.collect()
}

/// Parses `git worktree list --porcelain -z`. `self_dir` is this worktree's
/// top level, to set `is_self`.
pub fn parse_worktrees(output: &[u8], self_dir: &std::path::Path) -> Vec<LinkedWorktree> {
	let mut out = Vec::new();
	let mut current: Option<LinkedWorktree> = None;
	for field in output.split(|&b| b == 0) {
		if field.is_empty() {
			out.extend(current.take());
			continue;
		}
		let text = String::from_utf8_lossy(field);
		let (key, value) = match text.split_once(' ') {
			Some((k, v)) => (k, Some(v)),
			None => (text.as_ref(), None),
		};
		if key == "worktree" {
			out.extend(current.take());
			let path = value.unwrap_or_default().to_string();
			current = Some(LinkedWorktree {
				is_self: same_path(std::path::Path::new(&path), self_dir),
				path,
				head: None,
				branch: None,
				detached: false,
				locked: false,
				prunable: false,
			});
			continue;
		}
		let Some(worktree) = current.as_mut() else {
			continue;
		};
		match key {
			"HEAD" => worktree.head = value.and_then(Oid::parse),
			"branch" => worktree.branch = value.map(str::to_string),
			"detached" => worktree.detached = true,
			"locked" => worktree.locked = true,
			"prunable" => worktree.prunable = true,
			_ => {}
		}
	}
	out.extend(current);
	out
}

fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
	match (a.canonicalize(), b.canonicalize()) {
		(Ok(a), Ok(b)) => a == b,
		_ => a == b,
	}
}

/// The prerequisite commits a bundle header names.
pub fn bundle_prerequisites(header: &[u8]) -> Vec<Oid> {
	let mut out = Vec::new();
	for line in header.split(|&b| b == b'\n').skip(1) {
		if line.is_empty() {
			break;
		}
		if let Some(rest) = line.strip_prefix(b"-") {
			let name = rest.split(|&b| b == b' ').next().unwrap_or_default();
			if let Some(oid) = oid(name) {
				out.push(oid);
			}
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	const A: &str = "1111111111111111111111111111111111111111";
	const B: &str = "2222222222222222222222222222222222222222";

	#[test]
	fn status_records_parse_with_odd_names() {
		let output = format!(
			"# branch.oid {A}\0# branch.head main\0# branch.ab +2 -1\0\
			 1 .M N... 100644 100644 100644 {A} {A} a b\nc\0\
			 u UU N... 100644 100644 100644 100644 {A} {B} {A} -dash\0? new file\0"
		);
		let records = parse_status(output.as_bytes()).unwrap();
		let headers = branch_headers(&records);
		assert_eq!(headers.head.as_deref(), Some("main"));
		assert_eq!((headers.ahead, headers.behind), (2, 1));
		match &records[3] {
			StatusRecord::Changed(c) => {
				assert_eq!(c.path, RepoPath::from("a b\nc"));
				assert_eq!(&c.xy, b".M");
			}
			other => panic!("{other:?}"),
		}
		match &records[4] {
			StatusRecord::Unmerged(u) => assert_eq!(u.path, RepoPath::from("-dash")),
			other => panic!("{other:?}"),
		}
		assert_eq!(
			records[5],
			StatusRecord::Untracked(RepoPath::from("new file"))
		);
	}

	#[test]
	fn raw_diff_parses() {
		let zero = "0".repeat(40);
		let output =
			format!(":100644 000000 {A} {zero} D\0gone\0:000000 100755 {zero} {B} A\0x y\0");
		let diffs = parse_raw_diff(output.as_bytes()).unwrap();
		assert_eq!(diffs.len(), 2);
		assert_eq!(diffs[0].dst_mode, 0);
		assert_eq!(diffs[1].dst_mode, 0o100755);
		assert_eq!(diffs[1].path, RepoPath::from("x y"));
	}

	#[test]
	fn bundle_header_lists_prerequisites() {
		let header = format!("# v2 git bundle\n-{A} base commit\n{B} refs/heads/main\n\nPACK");
		assert_eq!(bundle_prerequisites(header.as_bytes()), vec![Oid(A.into())]);
	}
}
