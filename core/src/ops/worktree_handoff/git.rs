//! The git runner materialization uses.
//!
//! Unlike capture, materialization builds a repository, so it has to run
//! writing commands and reach the network. It still runs every command with
//! hooks, fsmonitor, pagers and prompts off, drops `GIT_*` variables that
//! would point git at another repository, and empties every filter driver so
//! checked-out bytes match the raw bytes capture stored. The harness's
//! credential is passed as a one-command `credential.helper`, so it never
//! reaches the new repository's config, an argument list or the environment.

use std::{
	ffi::OsString,
	path::{Path, PathBuf},
	process::Stdio,
	time::Duration,
};

use tokio::{io::AsyncWriteExt, process::Command};

use super::MaterializeError;

/// Config set on every invocation, ahead of anything a repository says.
const FIXED_CONFIG: &[(&str, &str)] = &[
	("core.fsmonitor", "false"),
	("core.pager", "cat"),
	("core.hooksPath", "/dev/null"),
	("core.askPass", ""),
	("protocol.ext.allow", "never"),
	("gc.auto", "0"),
	("maintenance.auto", "false"),
	("submodule.recurse", "false"),
	("fetch.recurseSubmodules", "false"),
	("diff.external", ""),
	("advice.detachedHead", "false"),
];

/// `GIT_*` variables kept from the daemon's environment; every other one is
/// removed from the child.
const KEPT_GIT_ENV: &[&str] = &[
	"GIT_CONFIG_GLOBAL",
	"GIT_CONFIG_SYSTEM",
	"GIT_CONFIG_NOSYSTEM",
	"GIT_EXEC_PATH",
	"GIT_SSH_COMMAND",
];

/// How the harness lets git authenticate to the remote.
#[derive(Clone)]
pub enum GitCredential {
	/// A credential helper command line, used as `credential.helper`.
	Helper(String),
	/// A file holding a token, readable only by this user. Its path is
	/// passed to git; the token itself never is.
	TokenFile(PathBuf),
}

impl std::fmt::Debug for GitCredential {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Helper(_) => f.write_str("GitCredential::Helper(..)"),
			Self::TokenFile(path) => write!(f, "GitCredential::TokenFile({})", path.display()),
		}
	}
}

fn shell_quote(text: &str) -> String {
	format!("'{}'", text.replace('\'', "'\\''"))
}

impl GitCredential {
	fn helper(&self) -> Result<String, MaterializeError> {
		match self {
			Self::Helper(command) => Ok(command.clone()),
			Self::TokenFile(path) => {
				check_token_file(path)?;
				let path = path.to_str().ok_or_else(|| {
					MaterializeError::Credential("token path is not UTF-8".into())
				})?;
				// The token is read by the helper's shell at request time, so it
				// is only ever on the helper's stdout, which git reads.
				Ok(format!(
					"!f() {{ test \"$1\" = get || exit 0; echo username=x-access-token; printf 'password=%s\\n' \"$(cat {})\"; }}; f",
					shell_quote(path)
				))
			}
		}
	}
}

#[cfg(unix)]
fn check_token_file(path: &Path) -> Result<(), MaterializeError> {
	use std::os::unix::fs::PermissionsExt;
	let meta = std::fs::metadata(path)
		.map_err(|e| MaterializeError::Credential(format!("token file: {e}")))?;
	if !meta.is_file() {
		return Err(MaterializeError::Credential(
			"token file is not a regular file".into(),
		));
	}
	if meta.permissions().mode() & 0o077 != 0 {
		return Err(MaterializeError::Credential(
			"token file must not be readable by group or others".into(),
		));
	}
	Ok(())
}

#[cfg(not(unix))]
fn check_token_file(path: &Path) -> Result<(), MaterializeError> {
	let meta = std::fs::metadata(path)
		.map_err(|e| MaterializeError::Credential(format!("token file: {e}")))?;
	if !meta.is_file() {
		return Err(MaterializeError::Credential(
			"token file is not a regular file".into(),
		));
	}
	Ok(())
}

/// Runs git commands in one directory with the fixed hardening.
#[derive(Clone)]
pub struct Git {
	program: PathBuf,
	cwd: PathBuf,
	timeout: Duration,
	config: Vec<(String, String)>,
	lazy_fetch: bool,
}

pub struct Output {
	pub code: Option<i32>,
	pub stdout: Vec<u8>,
}

pub fn os(args: &[&str]) -> Vec<OsString> {
	args.iter().map(OsString::from).collect()
}

impl Git {
	pub fn new(
		program: impl Into<PathBuf>,
		cwd: impl Into<PathBuf>,
		timeout: Duration,
		credential: Option<&GitCredential>,
	) -> Result<Self, MaterializeError> {
		let mut config: Vec<(String, String)> = FIXED_CONFIG
			.iter()
			.map(|(k, v)| (k.to_string(), v.to_string()))
			.collect();
		// An empty value clears helpers from global config, so only the
		// harness's credential is ever offered.
		config.push(("credential.helper".into(), String::new()));
		if let Some(credential) = credential {
			config.push(("credential.helper".into(), credential.helper()?));
		}
		Ok(Self {
			program: program.into(),
			cwd: cwd.into(),
			timeout,
			config,
			lazy_fetch: true,
		})
	}

	pub fn at(&self, cwd: impl Into<PathBuf>) -> Self {
		Self {
			cwd: cwd.into(),
			..self.clone()
		}
	}

	/// The same runner with on-demand object fetches off, for probes that
	/// must answer from local objects only.
	pub fn offline(&self) -> Self {
		Self {
			lazy_fetch: false,
			..self.clone()
		}
	}

	/// Empties every filter driver the effective config defines.
	pub async fn neutralize_filters(&mut self) -> Result<(), MaterializeError> {
		let out = self
			.run_allow(&os(&["config", "-z", "--get-regexp", r"^filter\."]), &[1])
			.await?;
		let mut names: Vec<String> = Vec::new();
		for record in out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
			let key = record.split(|&b| b == b'\n').next().unwrap_or_default();
			let key = String::from_utf8_lossy(key);
			if let Some(rest) = key.strip_prefix("filter.") {
				if let Some((name, _)) = rest.rsplit_once('.') {
					if !names.iter().any(|n| n == name) {
						names.push(name.to_string());
					}
				}
			}
		}
		for name in names {
			for (var, value) in [
				("clean", ""),
				("smudge", ""),
				("process", ""),
				("required", "false"),
			] {
				self.config
					.push((format!("filter.{name}.{var}"), value.to_string()));
			}
		}
		Ok(())
	}

	fn command(&self, args: &[OsString]) -> Command {
		let mut command = Command::new(&self.program);
		command.current_dir(&self.cwd);
		for (key, _) in std::env::vars_os() {
			let name = key.to_string_lossy();
			if name.starts_with("GIT_") && !KEPT_GIT_ENV.contains(&name.as_ref()) {
				command.env_remove(&key);
			}
		}
		command
			.env("GIT_TERMINAL_PROMPT", "0")
			.env("GIT_NO_REPLACE_OBJECTS", "1")
			.env("LC_ALL", "C")
			.arg("--no-pager");
		if !self.lazy_fetch {
			command.env("GIT_NO_LAZY_FETCH", "1");
		}
		for (key, value) in &self.config {
			command.arg("-c").arg(format!("{key}={value}"));
		}
		command.args(args);
		command.stdin(Stdio::null()).kill_on_drop(true);
		command
	}

	/// The subcommand alone, so no URL, path or credential reaches an error.
	fn describe(args: &[OsString]) -> String {
		let sub = args
			.first()
			.map(|a| a.to_string_lossy().into_owned())
			.unwrap_or_default();
		format!("git {sub}")
	}

	pub async fn run(&self, args: &[OsString]) -> Result<Vec<u8>, MaterializeError> {
		Ok(self.run_input(args, &[], None).await?.stdout)
	}

	pub async fn run_str(&self, args: &[&str]) -> Result<Vec<u8>, MaterializeError> {
		self.run(&os(args)).await
	}

	pub async fn run_allow(
		&self,
		args: &[OsString],
		ok: &[i32],
	) -> Result<Output, MaterializeError> {
		self.run_input(args, ok, None).await
	}

	pub async fn run_input(
		&self,
		args: &[OsString],
		ok: &[i32],
		input: Option<Vec<u8>>,
	) -> Result<Output, MaterializeError> {
		self.run_with_stdin(args, ok, input.map(Stdin::Bytes)).await
	}

	/// Runs a command with a file on stdin.
	pub async fn run_file_input(
		&self,
		args: &[OsString],
		input: &Path,
	) -> Result<Vec<u8>, MaterializeError> {
		Ok(self
			.run_with_stdin(args, &[], Some(Stdin::File(input.to_path_buf())))
			.await?
			.stdout)
	}

	async fn run_with_stdin(
		&self,
		args: &[OsString],
		ok: &[i32],
		input: Option<Stdin>,
	) -> Result<Output, MaterializeError> {
		let mut command = self.command(args);
		command.stdout(Stdio::piped()).stderr(Stdio::piped());
		let mut bytes = None;
		match input {
			Some(Stdin::Bytes(b)) => {
				command.stdin(Stdio::piped());
				bytes = Some(b);
			}
			Some(Stdin::File(path)) => {
				let file =
					std::fs::File::open(&path).map_err(|e| MaterializeError::Io(e.to_string()))?;
				command.stdin(Stdio::from(file));
			}
			None => {}
		}
		let mut child = command.spawn().map_err(|e| {
			if e.kind() == std::io::ErrorKind::NotFound {
				MaterializeError::GitUnavailable("git was not found".into())
			} else {
				MaterializeError::GitUnavailable(e.to_string())
			}
		})?;
		if let Some(bytes) = bytes {
			let mut stdin = child.stdin.take().expect("stdin is piped");
			tokio::spawn(async move {
				let _ = stdin.write_all(&bytes).await;
			});
		}
		let output = tokio::time::timeout(self.timeout, child.wait_with_output())
			.await
			.map_err(|_| MaterializeError::Timeout(Self::describe(args)))?
			.map_err(|e| MaterializeError::Io(e.to_string()))?;
		let code = output.status.code();
		if !output.status.success() && !code.is_some_and(|c| ok.contains(&c)) {
			let text = String::from_utf8_lossy(&output.stderr);
			let tail: String = text
				.chars()
				.rev()
				.take(512)
				.collect::<Vec<_>>()
				.into_iter()
				.rev()
				.collect();
			return Err(MaterializeError::GitFailed {
				cmd: Self::describe(args),
				code,
				stderr_tail: tail.trim().to_string(),
			});
		}
		Ok(Output {
			code,
			stdout: output.stdout,
		})
	}
}

enum Stdin {
	Bytes(Vec<u8>),
	File(PathBuf),
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn quoting_survives_single_quotes() {
		assert_eq!(shell_quote("a'b"), "'a'\\''b'");
	}

	#[test]
	fn helper_debug_hides_the_command() {
		let text = format!("{:?}", GitCredential::Helper("secret-cmd".into()));
		assert!(!text.contains("secret"));
	}
}
