//! How `sd mount` takes its grant token: never from an argument.
//!
//! These run the built `sd-cli` against a URL nothing answers, so each run
//! ends after the token is read, whichever mount frontend the build has.

use std::{path::Path, process::Stdio, time::Duration};

use tempfile::TempDir;
#[cfg(target_os = "linux")]
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const URL: &str = "http://127.0.0.1:9/";
const TOKEN: &str = "sdg_mount_token_test_secret";

fn sd_mount(dir: &Path) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_sd-cli"));
	command
		.arg("mount")
		.arg(URL)
		.arg(dir)
		.env_remove("SD_GRANT_TOKEN")
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	command
}

async fn finish(command: &mut Command) -> (bool, String) {
	let output = tokio::time::timeout(Duration::from_secs(60), command.output())
		.await
		.expect("sd mount finished")
		.expect("run sd-cli");
	(
		output.status.success(),
		String::from_utf8_lossy(&output.stderr).into_owned(),
	)
}

#[tokio::test]
async fn a_token_argument_is_a_parse_error() {
	let temp = TempDir::new().unwrap();
	let (ok, stderr) = finish(sd_mount(temp.path()).args(["--token", TOKEN])).await;
	assert!(!ok);
	assert!(stderr.contains("--token"), "{stderr}");
	assert!(!stderr.contains("no grant token"), "{stderr}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_token_file_others_can_read_is_refused() {
	use std::os::unix::fs::PermissionsExt;

	let temp = TempDir::new().unwrap();
	let file = temp.path().join("token");
	std::fs::write(&file, TOKEN).unwrap();
	std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
	let mount = temp.path().join("mnt");
	std::fs::create_dir(&mount).unwrap();
	let (ok, stderr) = finish(sd_mount(&mount).arg("--token-file").arg(&file)).await;
	assert!(!ok);
	assert!(stderr.contains("chmod 600"), "{stderr}");
}

#[tokio::test]
async fn without_a_token_it_says_where_one_goes() {
	let temp = TempDir::new().unwrap();
	let (ok, stderr) = finish(&mut sd_mount(temp.path())).await;
	assert!(!ok);
	assert!(stderr.contains("--token-file"), "{stderr}");
	assert!(stderr.contains("SD_GRANT_TOKEN"), "{stderr}");
}

#[tokio::test]
async fn the_environment_still_carries_a_token() {
	let temp = TempDir::new().unwrap();
	let (ok, stderr) = finish(sd_mount(temp.path()).env("SD_GRANT_TOKEN", TOKEN)).await;
	assert!(!ok);
	assert!(
		stderr.contains("Using the token in SD_GRANT_TOKEN"),
		"{stderr}"
	);
	assert!(!stderr.contains(TOKEN), "{stderr}");
}

/// While `sd mount --token-file -` waits on standard input, and after it
/// has the token, the process's arguments never hold it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_token_never_reaches_the_process_arguments() {
	let temp = TempDir::new().unwrap();
	let mut child = sd_mount(temp.path())
		.args(["--token-file", "-"])
		.stdin(Stdio::piped())
		.spawn()
		.unwrap();
	let pid = child.id().unwrap();
	let cmdline = || std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
	let holds_token = |bytes: &[u8]| bytes.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes());

	tokio::time::sleep(Duration::from_millis(200)).await;
	let before = cmdline();
	assert!(!before.is_empty());
	assert!(!holds_token(&before));

	let mut stdin = child.stdin.take().unwrap();
	stdin.write_all(TOKEN.as_bytes()).await.unwrap();
	drop(stdin);
	let after = cmdline();
	assert!(!holds_token(&after));

	let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
		.await
		.unwrap()
		.unwrap();
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert!(!output.status.success());
	assert!(!stderr.contains("no token"), "{stderr}");
	assert!(!stderr.contains(TOKEN), "{stderr}");
}
