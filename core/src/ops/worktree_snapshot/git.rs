//! The one way capture runs `git`.
//!
//! Capture must leave the repository exactly as it found it, and agents can
//! put arbitrary config, attributes and hooks into a repository. So every
//! command goes through [`GitRunner`], which refuses any subcommand that can
//! write and runs the rest with optional locks off, no prompts, no pager, no
//! fsmonitor, no lazy fetch, and every configured filter driver neutralized.
//! Neutralizing filters means tracked files are compared as raw bytes, which
//! is also what a snapshot stores. Environment variables that would point git
//! at another repository or inject config are dropped from the child.

use std::{
	ffi::OsString,
	path::{Path, PathBuf},
	process::Stdio,
	time::Duration,
};

use tokio::{
	io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
	process::{Child, ChildStdout, Command},
	time::Instant,
};

use super::capture::CaptureError;

/// Config set on every invocation, ahead of anything the repository says.
const FIXED_CONFIG: &[(&str, &str)] = &[
	("core.fsmonitor", "false"),
	("core.pager", "cat"),
	("core.hooksPath", "/dev/null"),
	("core.askPass", ""),
	("credential.helper", ""),
	("protocol.allow", "never"),
	("gc.auto", "0"),
	("maintenance.auto", "false"),
	("status.submoduleSummary", "false"),
	("submodule.recurse", "false"),
	("diff.external", ""),
];

/// Child environment variables kept from the daemon's environment. Every
/// other `GIT_*` variable is removed.
const KEPT_GIT_ENV: &[&str] = &[
	"GIT_CONFIG_GLOBAL",
	"GIT_CONFIG_SYSTEM",
	"GIT_CONFIG_NOSYSTEM",
	"GIT_EXEC_PATH",
];

/// Runs read-only git commands in one working directory.
#[derive(Clone)]
pub struct GitRunner {
	cwd: PathBuf,
	spool: PathBuf,
	timeout: Duration,
	config: Vec<(String, String)>,
}

fn os(args: &[&str]) -> Vec<OsString> {
	args.iter().map(OsString::from).collect()
}

impl GitRunner {
	/// A runner with the fixed hardening only. Call [`Self::neutralize_filters`]
	/// before running anything that may read working-tree content.
	pub fn new(cwd: impl Into<PathBuf>, spool: impl Into<PathBuf>, timeout: Duration) -> Self {
		Self {
			cwd: cwd.into(),
			spool: spool.into(),
			timeout,
			config: FIXED_CONFIG
				.iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect(),
		}
	}

	pub fn cwd(&self) -> &Path {
		&self.cwd
	}

	/// The same hardening, run from another directory such as a submodule.
	pub fn at(&self, cwd: impl Into<PathBuf>) -> Self {
		Self {
			cwd: cwd.into(),
			..self.clone()
		}
	}

	/// Empties every filter driver this repository's config defines, so no
	/// clean, smudge or process command it names can run. Reading config runs
	/// nothing, so this lookup is safe before the overrides exist.
	pub async fn neutralize_filters(&mut self) -> Result<Vec<String>, CaptureError> {
		let out = self
			.run_allow(&os(&["config", "-z", "--get-regexp", r"^filter\."]), &[1])
			.await?;
		let mut names = Vec::new();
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
		for name in &names {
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
		Ok(names)
	}

	/// Refuses anything outside the read-only allowlist, before spawning.
	pub fn check(&self, args: &[OsString]) -> Result<(), CaptureError> {
		let refuse = |why: &str| {
			Err(CaptureError::GitRefused(format!(
				"{}: {why}",
				args.iter()
					.take(3)
					.map(|a| a.to_string_lossy())
					.collect::<Vec<_>>()
					.join(" ")
			)))
		};
		let Some(sub) = args.first().and_then(|a| a.to_str()) else {
			return refuse("no subcommand");
		};
		let rest = &args[1..];
		let flag = |name: &str| rest.iter().any(|a| a == name);
		let positionals = || {
			let mut out = Vec::new();
			let mut after_dashes = false;
			for arg in rest {
				if after_dashes || !arg.to_string_lossy().starts_with('-') {
					out.push(arg);
				} else if arg == "--" {
					after_dashes = true;
				}
			}
			out
		};
		match sub {
			"rev-parse" | "ls-files" | "rev-list" | "for-each-ref" | "var" | "version"
			| "status" | "diff-index" => Ok(()),
			"symbolic-ref" => {
				if flag("-d") || flag("--delete") || positionals().len() > 1 {
					refuse("only reading a symbolic ref is allowed")
				} else {
					Ok(())
				}
			}
			"cat-file" => {
				if flag("--filters") || flag("--textconv") || flag("--batch-command") {
					refuse("filters and textconv are not allowed")
				} else {
					Ok(())
				}
			}
			"reflog" => match rest.first().and_then(|a| a.to_str()) {
				Some("show") => Ok(()),
				_ => refuse("only reflog show is allowed"),
			},
			"worktree" => match rest.first().and_then(|a| a.to_str()) {
				Some("list") => Ok(()),
				_ => refuse("only worktree list is allowed"),
			},
			"config" => {
				const READ: &[&str] = &["--get", "--get-all", "--get-regexp", "--list", "-l"];
				const SAFE: &[&str] = &[
					"-z",
					"--null",
					"--bool",
					"--int",
					"--path",
					"--local",
					"--worktree",
					"--includes",
				];
				let mut reads = 0;
				for arg in rest {
					let text = arg.to_string_lossy();
					if READ.contains(&text.as_ref()) {
						reads += 1;
					} else if text.starts_with('-') && !SAFE.contains(&text.as_ref()) {
						return refuse("only read forms of config are allowed");
					}
				}
				let names = positionals().len();
				if reads != 1 || names > 2 {
					refuse("only read forms of config are allowed")
				} else {
					Ok(())
				}
			}
			"bundle" => {
				if rest.first().and_then(|a| a.to_str()) != Some("create") {
					return refuse("only bundle create is allowed");
				}
				let output = rest
					.iter()
					.skip(1)
					.find(|a| !a.to_string_lossy().starts_with('-'));
				match output {
					Some(path) if self.in_spool(Path::new(path)) => Ok(()),
					_ => refuse("a bundle may only be written to the spool directory"),
				}
			}
			"pack-objects" => {
				if !flag("--stdout") || !positionals().is_empty() {
					refuse("pack-objects must write to stdout")
				} else {
					Ok(())
				}
			}
			_ => refuse("not a read-only subcommand"),
		}
	}

	fn in_spool(&self, path: &Path) -> bool {
		use std::path::Component;
		path.is_absolute()
			&& path.starts_with(&self.spool)
			&& !path.components().any(|c| matches!(c, Component::ParentDir))
	}

	fn command(&self, args: &[OsString]) -> Command {
		let mut command = Command::new("git");
		command.current_dir(&self.cwd);
		for (key, _) in std::env::vars_os() {
			let name = key.to_string_lossy();
			if name.starts_with("GIT_") && !KEPT_GIT_ENV.contains(&name.as_ref()) {
				command.env_remove(&key);
			}
		}
		command
			.env("GIT_OPTIONAL_LOCKS", "0")
			.env("GIT_TERMINAL_PROMPT", "0")
			.env("GIT_NO_REPLACE_OBJECTS", "1")
			.env("GIT_NO_LAZY_FETCH", "1")
			.env("LC_ALL", "C")
			.arg("--no-pager");
		for (key, value) in &self.config {
			command.arg("-c").arg(format!("{key}={value}"));
		}
		let mut args = args.to_vec();
		if args.first().is_some_and(|a| a == "diff-index") {
			args.insert(1, "--no-ext-diff".into());
			args.insert(2, "--no-textconv".into());
		}
		command.args(args);
		command.stdin(Stdio::null()).kill_on_drop(true);
		command
	}

	fn describe(args: &[OsString]) -> String {
		let mut text = String::from("git");
		for arg in args.iter().take(4) {
			text.push(' ');
			text.push_str(&arg.to_string_lossy());
		}
		text
	}

	fn spawn_error(e: std::io::Error) -> CaptureError {
		if e.kind() == std::io::ErrorKind::NotFound {
			CaptureError::GitUnavailable("git was not found on PATH".into())
		} else {
			CaptureError::GitUnavailable(e.to_string())
		}
	}

	/// Runs a command and returns its output, failing on a non-zero exit.
	pub async fn run(&self, args: &[OsString]) -> Result<Vec<u8>, CaptureError> {
		Ok(self.run_allow(args, &[]).await?.stdout)
	}

	/// Shorthand for string arguments.
	pub async fn run_str(&self, args: &[&str]) -> Result<Vec<u8>, CaptureError> {
		self.run(&os(args)).await
	}

	/// Runs a command, accepting exit codes in `ok` as well as 0.
	pub async fn run_allow(&self, args: &[OsString], ok: &[i32]) -> Result<Output, CaptureError> {
		self.run_input(args, ok, None).await
	}

	/// Runs a command with `input` on stdin.
	pub async fn run_input(
		&self,
		args: &[OsString],
		ok: &[i32],
		input: Option<Vec<u8>>,
	) -> Result<Output, CaptureError> {
		self.check(args)?;
		let mut command = self.command(args);
		command.stdout(Stdio::piped()).stderr(Stdio::piped());
		if input.is_some() {
			command.stdin(Stdio::piped());
		}
		let mut child = command.spawn().map_err(Self::spawn_error)?;
		if let Some(input) = input {
			let mut stdin = child.stdin.take().expect("stdin is piped");
			tokio::spawn(async move {
				let _ = stdin.write_all(&input).await;
			});
		}
		let output = tokio::time::timeout(self.timeout, child.wait_with_output())
			.await
			.map_err(|_| CaptureError::Timeout(Self::describe(args)))?
			.map_err(|e| CaptureError::Io(e.to_string()))?;
		let code = output.status.code();
		if !output.status.success() && !code.is_some_and(|c| ok.contains(&c)) {
			return Err(Self::failed(args, code, &output.stderr));
		}
		Ok(Output {
			code,
			stdout: output.stdout,
		})
	}

	fn failed(args: &[OsString], code: Option<i32>, stderr: &[u8]) -> CaptureError {
		let text = String::from_utf8_lossy(stderr);
		let tail: String = text
			.chars()
			.rev()
			.take(512)
			.collect::<Vec<_>>()
			.into_iter()
			.rev()
			.collect();
		CaptureError::GitFailed {
			cmd: Self::describe(args),
			code,
			stderr_tail: tail.trim().to_string(),
		}
	}

	/// Runs a command with its stdout written to `path` in the spool.
	pub async fn run_to_file(
		&self,
		args: &[OsString],
		input: Option<Vec<u8>>,
		path: &Path,
	) -> Result<(), CaptureError> {
		self.check(args)?;
		if !self.in_spool(path) {
			return Err(CaptureError::GitRefused(
				"output outside the spool directory".into(),
			));
		}
		let file = std::fs::File::create(path).map_err(|e| CaptureError::Io(e.to_string()))?;
		let mut command = self.command(args);
		command.stdout(Stdio::from(file)).stderr(Stdio::piped());
		if input.is_some() {
			command.stdin(Stdio::piped());
		}
		let mut child = command.spawn().map_err(Self::spawn_error)?;
		if let Some(input) = input {
			let mut stdin = child.stdin.take().expect("stdin is piped");
			tokio::spawn(async move {
				let _ = stdin.write_all(&input).await;
			});
		}
		let output = tokio::time::timeout(self.timeout, child.wait_with_output())
			.await
			.map_err(|_| CaptureError::Timeout(Self::describe(args)))?
			.map_err(|e| CaptureError::Io(e.to_string()))?;
		if !output.status.success() {
			return Err(Self::failed(args, output.status.code(), &output.stderr));
		}
		Ok(())
	}

	/// Starts a command whose stdout is read as NUL-terminated records.
	pub async fn stream(&self, args: &[OsString]) -> Result<GitStream, CaptureError> {
		self.check(args)?;
		let mut command = self.command(args);
		command.stdout(Stdio::piped()).stderr(Stdio::piped());
		let mut child = command.spawn().map_err(Self::spawn_error)?;
		let stdout = child.stdout.take().expect("stdout is piped");
		let mut stderr = child.stderr.take().expect("stderr is piped");
		let stderr_task = tokio::spawn(async move {
			let mut buf = Vec::new();
			let _ = stderr.read_to_end(&mut buf).await;
			buf
		});
		Ok(GitStream {
			child,
			reader: BufReader::new(stdout),
			deadline: Instant::now() + self.timeout,
			args: args.to_vec(),
			stderr: Some(stderr_task),
		})
	}
}

pub struct Output {
	pub code: Option<i32>,
	pub stdout: Vec<u8>,
}

/// A running command read one NUL-terminated record at a time, so a huge
/// listing never sits in memory whole.
pub struct GitStream {
	child: Child,
	reader: BufReader<ChildStdout>,
	deadline: Instant,
	args: Vec<OsString>,
	stderr: Option<tokio::task::JoinHandle<Vec<u8>>>,
}

impl GitStream {
	pub async fn next(&mut self) -> Result<Option<Vec<u8>>, CaptureError> {
		let mut record = Vec::new();
		let read = tokio::time::timeout_at(self.deadline, self.reader.read_until(0, &mut record))
			.await
			.map_err(|_| CaptureError::Timeout(GitRunner::describe(&self.args)))?
			.map_err(|e| CaptureError::Io(e.to_string()))?;
		if read == 0 {
			return Ok(None);
		}
		if record.last() == Some(&0) {
			record.pop();
		}
		Ok(Some(record))
	}

	/// Waits for a clean exit after the last record.
	pub async fn finish(mut self) -> Result<(), CaptureError> {
		let status = tokio::time::timeout_at(self.deadline, self.child.wait())
			.await
			.map_err(|_| CaptureError::Timeout(GitRunner::describe(&self.args)))?
			.map_err(|e| CaptureError::Io(e.to_string()))?;
		if status.success() {
			return Ok(());
		}
		let stderr = match self.stderr.take() {
			Some(task) => task.await.unwrap_or_default(),
			None => Vec::new(),
		};
		Err(GitRunner::failed(&self.args, status.code(), &stderr))
	}

	/// Stops the command early.
	pub async fn kill(&mut self) {
		let _ = self.child.kill().await;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn spool() -> PathBuf {
		std::env::temp_dir().join("sd-test-spool")
	}

	fn runner() -> GitRunner {
		GitRunner::new("/nonexistent", spool(), Duration::from_secs(5))
	}

	/// Arguments starting with `/spool` name the test spool, which must be
	/// absolute on every platform.
	fn refused(args: &[&str]) -> bool {
		let args: Vec<OsString> = args
			.iter()
			.map(|a| match a.strip_prefix("/spool") {
				Some(rest) => {
					let mut path = spool().into_os_string();
					path.push(rest);
					path
				}
				None => OsString::from(a),
			})
			.collect();
		matches!(runner().check(&args), Err(CaptureError::GitRefused(_)))
	}

	#[test]
	fn writing_subcommands_are_refused() {
		for args in [
			&["commit", "-m", "x"][..],
			&["stash"],
			&["stash", "create"],
			&["add", "."],
			&["gc"],
			&["fetch"],
			&["push"],
			&["checkout", "main"],
			&["reset", "--hard"],
			&["update-index", "--refresh"],
			&["update-ref", "HEAD", "x"],
			&["hash-object", "-w", "f"],
			&["lfs", "fetch"],
			&["submodule", "update"],
			&["reflog", "expire"],
			&["reflog", "delete", "x"],
			&["worktree", "add", "x"],
			&["worktree", "prune"],
			&["symbolic-ref", "HEAD", "refs/heads/x"],
			&["symbolic-ref", "-d", "HEAD"],
			&["config", "user.name", "x"],
			&["config", "--add", "a.b", "c"],
			&["config", "--unset", "a.b"],
			&["config", "--get", "a.b", "--replace-all"],
			&["bundle", "create", "/elsewhere/b", "HEAD"],
			&["bundle", "create", "/spool/../b", "HEAD"],
			&["bundle", "unbundle", "x"],
			&["pack-objects", "base"],
			&["pack-objects", "--stdout", "base"],
			&["cat-file", "--filters", "HEAD:x"],
		] {
			assert!(refused(args), "{args:?} must be refused");
		}
	}

	#[test]
	fn read_forms_are_allowed() {
		for args in [
			&["status", "--porcelain=v2"][..],
			&["rev-parse", "HEAD"],
			&["symbolic-ref", "-q", "HEAD"],
			&["config", "-z", "--get-regexp", "^remote\\."],
			&["config", "--bool", "--get", "core.sparseCheckout"],
			&["reflog", "show", "refs/stash"],
			&["worktree", "list", "--porcelain"],
			&[
				"bundle",
				"create",
				"/spool/x/b",
				"HEAD",
				"--not",
				"--remotes",
			],
			&["pack-objects", "--revs", "--stdout"],
			&["cat-file", "blob", "abc"],
		] {
			assert!(!refused(args), "{args:?} must be allowed");
		}
	}

	#[tokio::test]
	async fn refusal_happens_before_spawning() {
		// The working directory does not exist, so a spawn would fail with an
		// io error rather than a refusal.
		let result = runner().run_str(&["commit", "-m", "x"]).await;
		assert!(matches!(result, Err(CaptureError::GitRefused(_))));
	}
}
