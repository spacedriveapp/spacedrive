# Worktree snapshots

Status: capture and the store interface are built (`core/src/ops/worktree_snapshot/`),
and so is materializing a snapshot into a new directory
(`core/src/ops/worktree_handoff/`). Scheduling, the wire op and CLI for
materializing, and a production store are not.

## What a snapshot is

A coding agent works in a git worktree. If the machine running it dies,
sleeps or hands the work to another machine, the worktree has to come back
without copying the whole repository. The remote already has most of it. A
worktree snapshot holds only what the remote lacks:

- tracked files that differ from `HEAD`, including deletions, type changes
  and conflicted files
- untracked files that no ignore rule matches
- ignored files that a carry glob names
- a git bundle of every commit no remote-tracking ref reaches
- a pack of the stash commits, with the stash list in order
- the staged state that differs from `HEAD`, and every unmerged stage
- `HEAD`, the branch, the base commit a restore starts from, and the state
  files of a rebase, merge, cherry-pick, revert, `am` or bisect in progress
- submodule gitlinks, linked worktree layout, and the `git status` a faithful
  restore reproduces

A clean, fully pushed worktree produces one record of a few hundred bytes.

Files are compared with `HEAD`, not with the base. The bundle carries the
commits between base and `HEAD`, so content already inside an unpushed commit
is never stored a second time.

## Selection

| Path | Rule |
|---|---|
| Tracked and changed | Travels. A name matching `.env*` travels only when a carry glob names it, and is otherwise skipped as `secret_name` and marks the snapshot incomplete. Scratch globs do not apply. |
| Untracked, not ignored | Travels, unless a scratch glob matches (`scratch`) or the name matches `.env*` with no carry glob (`secret_name`). |
| Ignored | Travels only when a carry glob names it. A scratch glob still wins. |
| Anything in a git directory | Never read as content. Pack files and build output under ignored directories never travel. |

Carry and scratch globs use the protected-pattern syntax from
`core/src/ops/grants/protect.rs`: a leading `/` anchors at the worktree root,
anything else matches at every depth, and matching ignores case. Both lists
are empty by default.

Limits bound one capture. The defaults are 512 MiB per file, 50,000
untracked files, 10,000 untracked files under one top-level directory, 4 GiB
of new content and a 2 GiB bundle, with 60 seconds per git command. The
content budget covers everything a capture uploads: files, staged blobs, the
bundle and the stash pack. Staged blobs follow the same secret-name rule as
the working file. A
top-level directory over its limit, such as a `node_modules` that is not
ignored, is dropped whole and reported once. Untracked paths are read as a
stream, so memory stays bounded by the per-directory limit.

## Completeness

`complete` is false when a restore from the record would not reproduce the
worktree:

- a file skipped for size, a directory over its limit, or the content budget
- a tracked or carried file that was unreadable or vanished
- an untracked scan that hit its hard limit
- an omitted tracked secret
- a dirty submodule, since submodule contents are not captured
- any repository that uses Git LFS or sparse checkout, since restore does not
  rebuild either
- operation state over 1 MiB

Skipping a scratch file or an untracked secret is expected and does not make
a snapshot incomplete.

## Capture never writes git state

Agents cannot write `.git` (`agent-writes.md`). Capture keeps to the same
rule from the daemon side: it never writes inside the worktree or any git
directory, and it never removes or waits for a `*.lock` file.

All git commands go through `GitRunner` (`git.rs`):

- An allowlist admits only read-only subcommands and read-only forms of
  `config`, `symbolic-ref`, `reflog` and `worktree`. `bundle create` may write
  only into the capture's spool directory, and `pack-objects` only to stdout.
  Anything else is refused before a process starts.
- `GIT_OPTIONAL_LOCKS=0` stops `git status` from refreshing the index.
- `core.fsmonitor`, the pager, hooks, credential helpers, `diff.external` and
  every protocol are switched off with `-c` overrides, which also reach any
  child git process.
- Every filter driver the repository's config names is emptied, so no
  `clean`, `smudge` or `process` command runs. Tracked files are therefore
  compared as raw bytes, which is also what a snapshot stores. For LFS this
  means a modified file is stored as its real content, never as pointer text.
- `GIT_NO_LAZY_FETCH` stops a partial clone from reaching the network.
- Environment variables that redirect git, such as `GIT_DIR` or
  `GIT_CONFIG_PARAMETERS`, are removed from the child.

The acceptance suite fingerprints every git directory of every fixture before
and after capture and fails on any difference. It also captures with the git
directory made read-only, and against a repository whose config names a
filter, fsmonitor, pager, diff driver and hooks that would each leave a marker
file.

## The store

`SnapshotStore` (`store.rs`) is the only thing capture and a future scheduler
depend on. A store encrypts before any byte leaves the process, so capture
never holds a key, and capture refuses a store whose capabilities say it does
not encrypt. Objects are content addressed by the BLAKE3 hash of their
plaintext, and a store verifies that hash while it reads.

The head is the one pointer that makes a snapshot visible. A commit names the
record, every object the record references, the authority epoch and the
committing device. `check_commit` applies the rules every store shares:

| Commit | Result |
|---|---|
| First commit for the entry | Accepted. The store adopts its epoch and holder. |
| Epoch lower than the head's | `StaleEpoch` |
| Head version differs from the expected one | `Conflict` |
| Epoch more than one above the head's | `EpochSkip` |
| Same epoch, different device | `NotHolder` |
| Epoch one above the head's | Accepted. The committer becomes the holder. |
| Same epoch, same device | Accepted |

A store also refuses a head that names an object it does not have, and with
write-behind it makes every named object durable before the head is visible.
These are the rules a reader of the backup root record applies, so a store
cannot accept a head a reader would reject.

`store_conformance.rs` holds the checks every implementation must pass, plus
a canary check that no plaintext, object id or entry id reaches the backend.
`MemStore` and `FsStore` are test stores. `FsStore` seals objects with a key
it generates per instance and never persists, so it cannot back a real entry.

## Record format

The record (`record.rs`) is JSON with a `format` number. Readers ignore
fields they do not know. A golden file pins the serialized shape, and changing
it requires bumping `RECORD_FORMAT`. Paths that are valid UTF-8 serialize as
strings and any other bytes as `{"b64": ...}`, so every name round trips.

`digest` hashes the record with the sequence number, epoch, parent, time,
trigger and actor blanked. When a capture has the same digest as the head it
follows and runs at the same epoch and holder, `commit` writes nothing. A new
epoch or holder always commits, so a handoff moves authority even when no
file changed. `snapshot_once` reads the stored head first and, when the
in-memory state does not describe it, loads that head's record, so a restart
keeps the parent chain and still skips an unchanged commit.

A file's hash is reused across captures only when its size, inode, mtime and
ctime all match and both times are more than two seconds older than the
capture. If `HEAD` moves between reading status and building the bundle,
capture fails with `ConcurrentChange` and commits nothing.

`status` holds the `git status --porcelain=v2 --branch` output a restore
should reproduce, with the flags in `status::RECORDED_STATUS_ARGS`. It lists
the untracked files the snapshot holds, not the ones it skipped.

## History and retention

Each record names its parent. Worktree snapshot history does not follow a
space's `retention_days`. How long it is kept is not decided.

## Materializing a snapshot

`worktree_handoff::materialize_head` rebuilds the worktree a store's head
describes in a directory that does not exist yet, on any machine with `git`
and read access to the store. It never commits a head, so it never moves
authority.

1. Refuse, before any git command runs, a record that is incomplete or that
   uses LFS, sparse checkout or submodules (`unsupported_git_feature`). A
   capture that sees any of these already marks itself incomplete; the named
   refusal tells the caller why.
2. Claim the target by creating it as an empty directory, so a second run
   for the same target fails at once. Clone the base's remote into a
   directory beside it named `<target>.<random>.sd-partial`, with
   `--filter=blob:none --no-checkout`. A record with no base starts from
   `git init` and its full-history bundle.
3. Fetch the base, the bundle's prerequisites and `HEAD` by id when the clone
   did not bring them. If the remote no longer has one, fail with
   `base_missing`.
4. Import the bundle, set its refs, and check out `HEAD` with one
   `read-tree`, which fetches the needed blobs in a batch. Restore the branch,
   its upstream config, or a detached `HEAD`.
5. Remove deleted files, pruning directories that become empty, so a path
   can turn from a directory into a file or back. Then write every changed
   file to a staged file beside its path, check its
   BLAKE3 hash against the record, then rename it into place. Paths that
   leave the worktree, pass through a symlink or touch `.git` are refused.
6. Rebuild the index on top of `HEAD`: staged edits, staged removals and every
   unmerged stage, writing staged-only blobs from the snapshot and checking
   each git object name.
7. Import the stash pack and store the stashes oldest first. Write the state
   files of an operation in progress into the git directory.
8. Compare `HEAD`, the branch, the stash list, every overlaid file and the
   recorded `git status` with the result. Any difference fails the setup. A
   moved upstream changes only the `branch.ab` header and is reported as a
   note.
9. Rename the partial directory over the empty target.

Any failure, including a cancelled future, removes this run's partial
directory, its spool and the empty target, so a retry starts clean. A
directory this run did not create is never removed.

Credentials come from the caller as a credential helper command or a token
file readable only by its owner. They are passed as a `-c credential.helper`
override for each command, so they never reach the new repository's config.
A token file's contents never appear in an argument list or the
environment. Remote URLs that carry a password are refused.

## Not covered yet

- When to capture: a scheduler with debounce, a maximum interval and forced
  captures on commit, sleep and handoff.
- Restoring into an existing worktree, and the wire op and CLI for
  materializing.
- A production store.
- Submodule contents, commits on branches other than the checked-out one,
  and local tags no remote has.
- Windows.
