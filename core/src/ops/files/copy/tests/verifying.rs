//! A verified copy is read back in full, so damage done after the bytes were
//! read from the source is found.

use super::*;

/// Every way a local file is copied: the method, and whether its folder merges
/// into one already there.
fn ways() -> impl Iterator<Item = (CopyMethod, bool)> {
	[CopyMethod::Atomic, CopyMethod::Streaming]
		.into_iter()
		.flat_map(|method| [(method.clone(), false), (method, true)])
}

/// Copy `a.bin` with verification. Answers with the output and the folder it
/// lands in.
async fn verified(
	fixture: &Fixture,
	method: CopyMethod,
	merging: bool,
	bytes: &[u8],
	meanwhile: Option<fn(&Path)>,
	expected: Ended,
) -> (JobOutput, std::path::PathBuf) {
	let (from, into) = match merging {
		true => (fixture.source.join("f"), fixture.destination.join("f")),
		false => (fixture.source.clone(), fixture.destination.clone()),
	};
	std::fs::create_dir_all(&from).unwrap();
	std::fs::create_dir_all(&into).unwrap();
	let file = from.join("a.bin");
	std::fs::write(&file, bytes).unwrap();
	if let Some(meanwhile) = meanwhile {
		let into = into.clone();
		when_unlinking(&file, move |_| {
			meanwhile(&into);
			Ok(())
		});
	}
	let source = if merging { &from } else { &file };
	let mut job = copying(source, &fixture.destination, method);
	job.options.verify_checksum = true;
	(run(fixture, job, expected).await, into)
}

/// Change one byte of the unfinished copy in `folder`, at a place that a hash
/// of samples does not cover.
fn damage(folder: &Path) {
	let names = names(folder);
	let partial = names.iter().find(|name| name.ends_with(".sdpart"));
	let partial = folder.join(partial.expect("a partial file"));
	let mut bytes = std::fs::read(&partial).unwrap();
	bytes[20_000] ^= 1;
	std::fs::write(&partial, bytes).unwrap();
}

#[tokio::test]
async fn a_damaged_copy_fails_verification() {
	let mut missed = Vec::new();
	for (method, merging) in ways() {
		let fixture = Fixture::new().await;
		let bytes = vec![7u8; 300 * 1024];
		let way = format!("{method:?}, merging {merging}");
		let (output, into) = verified(
			&fixture,
			method,
			merging,
			&bytes,
			Some(damage),
			Ended::Failed,
		)
		.await;
		let failed = matches!(
			output,
			JobOutput::FileCopy {
				copied_count: 0,
				failed_count: 1,
				..
			}
		);
		if !failed || !names(&into).is_empty() {
			missed.push(way);
		}
	}
	assert!(missed.is_empty(), "not noticed: {missed:?}");
}

#[tokio::test]
async fn an_intact_copy_passes_verification() {
	let mut refused = Vec::new();
	for (method, merging) in ways() {
		for size in [0, 300 * 1024] {
			let fixture = Fixture::new().await;
			let bytes = vec![7u8; size];
			let way = format!("{method:?}, merging {merging}, {size} bytes");
			let (_, into) = verified(
				&fixture,
				method.clone(),
				merging,
				&bytes,
				None,
				Ended::Completed,
			)
			.await;
			if std::fs::read(into.join("a.bin")).ok() != Some(bytes) {
				refused.push(way);
			}
		}
	}
	assert!(refused.is_empty(), "refused: {refused:?}");
}

/// A streamed file is reported as completed only after it was read back. The
/// job's log is written in order, so it shows which came first.
#[tokio::test]
async fn a_streamed_copy_is_completed_only_after_it_is_read_back() {
	let fixture = Fixture::new().await;
	verified(
		&fixture,
		CopyMethod::Streaming,
		false,
		b"a",
		None,
		Ended::Completed,
	)
	.await;

	let log = std::fs::read_dir(fixture.library.job_logs_dir())
		.expect("job logs")
		.map(|entry| std::fs::read_to_string(entry.expect("entry").path()).expect("log"))
		.find(|log| log.contains("Checksum verification passed"))
		.expect("the copy was read back");
	let read_back = log.find("Checksum verification passed");
	let completed = log.find("File completed").expect("completion is logged");
	assert!(read_back < Some(completed), "{log}");
}
