//! A file in a trash folder is never the copy that stays, and the preview
//! says what the job then does.
//!
//! The trash folders here are ordinary folders with those names beneath a
//! temporary directory.

use std::collections::BTreeSet;

use super::*;
use crate::{
	infra::action::preflight::{PreviewableAction, ValidatedAction},
	ops::files::{
		delete::trashed::IN_TRASH,
		plan::{ChangeKind, FsPlan, SkipReason},
	},
};

/// A place for a trashed file on each platform. Each sorts before "Pictures".
const PLACES: [&str; 6] = [
	".Trash",
	".Trashes/501",
	".Trash-1000/files",
	".local/share/Trash/files",
	"$RECYCLE.BIN/S-1-5-21",
	".spacedrive/trash/job",
];

/// Copies of one content at `paths` beneath `root`, on disk and indexed.
async fn place(fixture: &Fixture, root: &Path, paths: &[String]) {
	let files: Vec<_> = paths.iter().map(|path| (path.clone(), "h")).collect();
	place_contents(fixture, root, &files).await;
}

/// Files beneath `root`, each with the sampled hash of its content.
async fn place_contents(fixture: &Fixture, root: &Path, files: &[(String, &str)]) {
	let tree: Vec<Entry<'_>> = files
		.iter()
		.map(|(path, hash)| (path.as_str(), FileKind::File, 4, T, Some(*hash), None, None))
		.collect();
	fixture.materialize(root, &tree);
	fixture.index(root, &tree).await;
}

fn named(paths: &[&str]) -> Vec<String> {
	paths.iter().map(|path| path.to_string()).collect()
}

fn duplicates(fixture: &Fixture, keep: Keep) -> DeleteTargets {
	DeleteTargets::Duplicates {
		duplicates: Duplicates {
			scope: Some(local(&fixture.source)),
			keep,
			min_size: None,
		},
	}
}

/// What `a` holds that `b` holds too.
fn both(a: impl Into<PathBuf>, b: impl Into<PathBuf>, by: CompareBy) -> DeleteTargets {
	DeleteTargets::Comparison {
		comparison: Comparison {
			a: local(a),
			b: local(b),
			by,
			show: CompareSet::Both,
			include_hidden: true,
		},
	}
}

fn rows(plan: &FsPlan, pick: impl Fn(&ChangeKind) -> bool) -> BTreeSet<PathBuf> {
	plan.changes
		.iter()
		.filter(|change| pick(&change.change))
		.filter_map(|change| change.path.path().cloned())
		.collect()
}

/// Preview and run `targets`, and check that exactly `going` is removed of
/// `all` and that the preview lists the same, with `left` as what stays
/// because of the trash.
async fn removes(
	fixture: &Fixture,
	targets: DeleteTargets,
	all: &[PathBuf],
	going: &[PathBuf],
	left: &[PathBuf],
	case: &str,
) {
	let plan = FileDeleteAction::preview(permanent(targets.clone()), &fixture.preview())
		.await
		.expect("planned");
	let set = |paths: &[PathBuf]| paths.iter().cloned().collect::<BTreeSet<_>>();
	let counts = run(fixture, targets, DeleteMode::Permanent).await;
	let gone: BTreeSet<PathBuf> = all.iter().filter(|path| !path.exists()).cloned().collect();
	assert_eq!(gone, set(going), "{case}: removed");
	assert_eq!(counts, Ok((going.len(), 0)), "{case}");
	assert_eq!(
		rows(&plan, |change| matches!(change, ChangeKind::Delete { .. })),
		set(going),
		"{case}: previewed"
	);
	let in_trash = ChangeKind::Skip {
		reason: SkipReason::InTrash,
	};
	assert_eq!(
		rows(&plan, |change| *change == in_trash),
		set(left),
		"{case}: previewed as left"
	);
}

/// The trashed copy sorts first. The first copy outside the trash stays, the
/// other ordinary copy goes, and the trashed one is left alone.
#[tokio::test]
async fn keeping_the_first_copy_passes_over_the_trash() {
	let fixture = Fixture::new().await;
	// One content for each place, named after it.
	let copies = |folder: &str| {
		PLACES
			.iter()
			.enumerate()
			.map(|(at, place)| (format!("{folder}/{at}.txt"), *place))
			.collect::<Vec<_>>()
	};
	let trashed: Vec<_> = PLACES
		.iter()
		.map(|place| (format!("{place}/x.txt"), *place))
		.collect();
	let files = [trashed, copies("Pictures"), copies("Videos")].concat();
	place_contents(&fixture, &fixture.source, &files).await;
	let all: Vec<PathBuf> = files
		.iter()
		.map(|(path, _)| fixture.source.join(path))
		.collect();
	let (left, going) = (&all[..PLACES.len()], &all[2 * PLACES.len()..]);
	let targets = duplicates(&fixture, Keep::First);
	removes(&fixture, targets, &all, going, left, "first").await;
}

/// A chosen copy stays, and of the others only those outside the trash go.
#[tokio::test]
async fn keeping_a_chosen_copy_leaves_the_trash_alone() {
	let fixture = Fixture::new().await;
	let paths = named(&[".Trash/x.txt", "Pictures/x.txt", "Pictures/y.txt"]);
	place(&fixture, &fixture.source, &paths).await;
	let all: Vec<PathBuf> = paths.iter().map(|path| fixture.source.join(path)).collect();
	let keep = Keep::These {
		paths: vec![local(&all[2])],
	};
	let targets = duplicates(&fixture, keep);
	let validation = FileDeleteAction::validate(&permanent(targets.clone()), &fixture.preview())
		.await
		.expect("validated");
	assert!(!validation.refuses(), "{:?}", validation.findings);
	assert_eq!(validation.facts.estimated_files, Some(1));
	assert!(validation
		.findings
		.iter()
		.any(|finding| finding.code == IN_TRASH));
	removes(&fixture, targets, &all, &all[1..2], &all[..1], "chosen").await;
}

/// With no other holder outside the trash nothing of the content goes.
async fn nothing_goes_keeping(keep: impl Fn(&Path) -> Keep) {
	let fixture = Fixture::new().await;
	let paths = named(&[".Trash/x.txt", "Pictures/x.txt"]);
	place(&fixture, &fixture.source, &paths).await;
	let all: Vec<PathBuf> = paths.iter().map(|path| fixture.source.join(path)).collect();
	let targets = duplicates(&fixture, keep(&all[1]));
	removes(&fixture, targets, &all, &[], &all[..1], "duplicates").await;
}

/// The same where the only copy in B is in the trash.
async fn nothing_goes_comparing(by: CompareBy) {
	let fixture = Fixture::new().await;
	place(&fixture, &fixture.destination, &named(&[".Trash/x.txt"])).await;
	place(&fixture, &fixture.other, &named(&["x.txt"])).await;
	let trash = fixture.destination.join(".Trash");
	let all = [fixture.other.join("x.txt"), trash.join("x.txt")];
	let targets = both(&fixture.other, trash, by);
	removes(&fixture, targets, &all, &[], &all[..1], "comparison").await;
}

#[tokio::test]
async fn nothing_goes_for_a_trashed_copy_keeping_the_first() {
	nothing_goes_keeping(|_| Keep::First).await;
}

#[tokio::test]
async fn nothing_goes_for_a_trashed_copy_keeping_a_chosen_one() {
	nothing_goes_keeping(|path| Keep::These {
		paths: vec![local(path)],
	})
	.await;
}

#[tokio::test]
async fn nothing_goes_for_a_trashed_copy_by_path() {
	nothing_goes_comparing(CompareBy::Path).await;
}

#[tokio::test]
async fn nothing_goes_for_a_trashed_copy_by_content() {
	nothing_goes_comparing(CompareBy::Content).await;
}

/// A content may be held both in the trash and outside it. The holder asked
/// for first is the trashed one, and the other stands in its place: with it
/// gone from the disk, the copy stays.
#[tokio::test]
async fn a_comparison_by_content_relies_on_the_copy_outside_the_trash() {
	join_all([true, false].map(|present| async move {
		let fixture = Fixture::new().await;
		let held = named(&[".Trash/x.txt", "Backup/x.txt"]);
		place(&fixture, &fixture.destination, &held).await;
		place(&fixture, &fixture.other, &named(&["x.txt"])).await;
		let copy = fixture.other.join("x.txt");
		let targets = both(&fixture.other, &fixture.destination, CompareBy::Content);
		if present {
			let going = [copy];
			removes(&fixture, targets, &going, &going, &[], "present").await;
		} else {
			std::fs::remove_file(fixture.destination.join("Backup/x.txt")).expect("removed");
			let counts = run(&fixture, targets, DeleteMode::Permanent).await;
			assert_eq!(counts, Ok((0, 1)));
			assert!(copy.exists());
		}
	}))
	.await;
}

/// A trashed file chosen to stay is refused with a reason by the validation,
/// the preview and the job, and nothing goes, even beside an ordinary choice.
#[tokio::test]
async fn a_trashed_file_cannot_be_chosen_to_stay() {
	let fixture = Fixture::new().await;
	let paths = named(&[".Trash/x.txt", "Pictures/x.txt", "Pictures/y.txt"]);
	place(&fixture, &fixture.source, &paths).await;
	let all: Vec<PathBuf> = paths.iter().map(|path| fixture.source.join(path)).collect();
	for chosen in [vec![local(&all[0])], vec![local(&all[1]), local(&all[0])]] {
		let targets = duplicates(&fixture, Keep::These { paths: chosen });
		let input = permanent(targets.clone());
		let validation = FileDeleteAction::validate(&input, &fixture.preview())
			.await
			.expect("validated");
		assert!(
			validation.errors().any(|finding| finding.code == IN_TRASH
				&& finding.path.as_ref() == Some(&local(&all[0]))),
			"{:?}",
			validation.findings
		);
		let error = FileDeleteAction::preview(input, &fixture.preview())
			.await
			.expect_err("a plan");
		assert!(error.to_string().contains("in the trash"), "{error}");
		refused(&fixture, targets, "in the trash").await;
		assert!(all.iter().all(|path| path.exists()));
	}
}

/// A job resumed after a restart keeps the file a fresh one would, wherever
/// its checkpoint is, and even where the checkpoint is past the trashed copy
/// alone.
#[tokio::test]
async fn a_resumed_job_passes_over_the_trash() {
	let cases = [
		(".Trash", "x.txt", vec![2, 3]),
		("Pictures", "a.txt", vec![2, 3]),
		("Pictures", "b.txt", vec![3]),
	];
	join_all(cases.map(|(directory, name, going)| async move {
		let fixture = Fixture::new().await;
		let paths = named(&[
			".Trash/x.txt",
			"Pictures/a.txt",
			"Pictures/b.txt",
			"Pictures/c.txt",
		]);
		place(&fixture, &fixture.source, &paths).await;
		resume_past(
			&fixture,
			&duplicates(&fixture, Keep::First),
			directory,
			name,
		)
		.await;
		let gone: Vec<usize> = (0..paths.len())
			.filter(|at| !fixture.source.join(&paths[*at]).exists())
			.collect();
		assert_eq!(gone, going, "past {directory}/{name}");
	}))
	.await;

	join_all([CompareBy::Path, CompareBy::Content].map(|by| async move {
		let fixture = Fixture::new().await;
		let held = named(&[".Trash/a.txt", ".Trash/b.txt", ".Trash/c.txt"]);
		place(&fixture, &fixture.destination, &held).await;
		place(
			&fixture,
			&fixture.other,
			&named(&["a.txt", "b.txt", "c.txt"]),
		)
		.await;
		let targets = both(&fixture.other, fixture.destination.join(".Trash"), by);
		resume_past(&fixture, &targets, "", "b.txt").await;
		assert!(fixture.other.join("c.txt").exists(), "{by:?}");
	}))
	.await;
}

/// The file that stays went to the trash after it was indexed, and a link in
/// its place, or in its folder's, still leads to it. The other copy is the
/// last one outside the trash, so it stays.
#[cfg(unix)]
#[tokio::test]
async fn a_link_into_the_trash_does_not_stand_for_a_copy() {
	// What moves, and how the copy left in place is counted: skipped for the
	// folder, failed for the file, which is no longer a regular one.
	for (moved, failed) in [("Backup", 0), ("Backup/x.txt", 1)] {
		for case in ["first", "chosen", "path", "content"] {
			let fixture = Fixture::new().await;
			let paths = named(&["Backup/x.txt", "Pictures/x.txt"]);
			place(&fixture, &fixture.source, &paths).await;
			let (backup, pictures) = (
				fixture.source.join("Backup"),
				fixture.source.join("Pictures"),
			);
			let targets = match case {
				"first" => duplicates(&fixture, Keep::First),
				"chosen" => duplicates(
					&fixture,
					Keep::These {
						paths: vec![local(backup.join("x.txt"))],
					},
				),
				"path" => both(&pictures, &backup, CompareBy::Path),
				_ => both(&pictures, &backup, CompareBy::Content),
			};

			let trash = fixture.source.join(".Trash");
			std::fs::create_dir(&trash).expect("trash");
			let from = fixture.source.join(moved);
			let to = trash.join(from.file_name().expect("name"));
			std::fs::rename(&from, &to).expect("trashed");
			std::os::unix::fs::symlink(&to, &from).expect("link");

			let counts = run(&fixture, targets, DeleteMode::Permanent).await;
			assert!(pictures.join("x.txt").exists(), "{moved}, {case}: removed");
			assert_eq!(counts, Ok((0, failed)), "{moved}, {case}");
		}
	}
}
