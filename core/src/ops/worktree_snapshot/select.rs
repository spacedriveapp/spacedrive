//! Which paths a snapshot carries.
//!
//! Untracked files travel unless they match a scratch glob or look like a
//! secret. Ignored files travel only when a carry glob names them, and
//! scratch still wins. A tracked change travels unless its name looks like a
//! secret and no carry glob names it. Globs use the protected-pattern syntax:
//! `/`-separated, a leading `/` anchors at the worktree root, anything else
//! matches at every depth, and matching ignores case.

use globset::GlobSet;

use super::{
	capture::CaptureError,
	record::{RepoPath, SkipReason},
};
use crate::ops::grants::protect;

/// The protected pattern that names secrets such as `.env.local`.
const SECRET_PATTERNS: &[&str] = &[".env*"];

pub struct Selector {
	carry: GlobSet,
	scratch: GlobSet,
	secret: GlobSet,
}

/// What to do with one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
	Include,
	Skip(SkipReason),
	/// Not a candidate at all, such as an ignored file no carry glob names.
	Leave,
}

impl Selector {
	pub fn new<S: AsRef<str>>(carry: &[S], scratch: &[S]) -> Result<Self, CaptureError> {
		let compile =
			|patterns: &[S]| protect::compile(patterns).map_err(CaptureError::InvalidPattern);
		Ok(Self {
			carry: compile(carry)?,
			scratch: compile(scratch)?,
			secret: protect::compile(SECRET_PATTERNS).expect("the secret pattern compiles"),
		})
	}

	fn key(path: &RepoPath) -> String {
		path.lossy().to_lowercase()
	}

	pub fn carried(&self, path: &RepoPath) -> bool {
		self.carry.is_match(Self::key(path))
	}

	pub fn scratch(&self, path: &RepoPath) -> bool {
		self.scratch.is_match(Self::key(path))
	}

	pub fn secret_name(&self, path: &RepoPath) -> bool {
		self.secret.is_match(Self::key(path))
	}

	/// A tracked path git reports as changed. Scratch does not apply.
	pub fn tracked(&self, path: &RepoPath) -> Verdict {
		if self.secret_name(path) && !self.carried(path) {
			Verdict::Skip(SkipReason::SecretName)
		} else {
			Verdict::Include
		}
	}

	/// An untracked path that no ignore rule matches.
	pub fn untracked(&self, path: &RepoPath) -> Verdict {
		if self.scratch(path) {
			Verdict::Skip(SkipReason::Scratch)
		} else if self.secret_name(path) && !self.carried(path) {
			Verdict::Skip(SkipReason::SecretName)
		} else {
			Verdict::Include
		}
	}

	/// An untracked path that an ignore rule matches.
	pub fn ignored(&self, path: &RepoPath) -> Verdict {
		if !self.carried(path) {
			Verdict::Leave
		} else if self.scratch(path) {
			Verdict::Skip(SkipReason::Scratch)
		} else {
			Verdict::Include
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn p(s: &str) -> RepoPath {
		RepoPath::from(s)
	}

	#[test]
	fn precedence() {
		let selector =
			Selector::new(&[".env.local", "/secrets/**"], &["*.log", ".env.local"]).unwrap();
		assert_eq!(selector.untracked(&p("src/new.rs")), Verdict::Include);
		assert_eq!(
			selector.untracked(&p(".env")),
			Verdict::Skip(SkipReason::SecretName)
		);
		assert_eq!(
			selector.untracked(&p("app/.ENV.production")),
			Verdict::Skip(SkipReason::SecretName)
		);
		assert_eq!(
			selector.untracked(&p("build.log")),
			Verdict::Skip(SkipReason::Scratch)
		);
		assert_eq!(selector.ignored(&p("target/x")), Verdict::Leave);
		assert_eq!(selector.ignored(&p("secrets/key")), Verdict::Include);
		assert_eq!(selector.ignored(&p("nested/secrets/key")), Verdict::Leave);
		assert_eq!(
			selector.ignored(&p("app/.env.local")),
			Verdict::Skip(SkipReason::Scratch),
			"scratch beats carry"
		);
		assert_eq!(
			selector.tracked(&p("x.log")),
			Verdict::Include,
			"tracked files ignore scratch"
		);
		assert_eq!(
			selector.tracked(&p(".env")),
			Verdict::Skip(SkipReason::SecretName)
		);
	}

	#[test]
	fn carry_lets_a_secret_travel() {
		let selector = Selector::new(&[".env"], &[] as &[&str]).unwrap();
		assert_eq!(selector.untracked(&p(".env")), Verdict::Include);
		assert_eq!(selector.tracked(&p("sub/.env")), Verdict::Include);
	}
}
