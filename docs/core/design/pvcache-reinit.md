# pvcache: reinitialization by replacement, and the seqlock writer's ordering

> **Status:** Built for SD-174 on PR #3534. Spacedrive agreed to option (b), reinit by replacement, at 03:20Z on 2026-12-26 (relayed by sd-native). The format is unchanged: `FORMAT_VERSION` stays 2. On Windows, `reinit_replaces_a_file_held_open_and_mapped` passes in the Windows unit job of Core Tests. That establishes the scenario it tests (one std-opened mapped `PvcacheReader` and one std-opened positional handle, on the CI runner's NTFS volume) and nothing wider: not every mapping, opener or filesystem.

## The gap

Before this change, `Pvcache::open_or_create_with_capacity` (`crates/pvcache/src/writer.rs`) reinitialized a file it could not adopt **in place**: one that was truncated, had bad magic, was an older format, or had another envelope. It called `set_len(0)` then `set_len(len)` on the same file, and stamped a fresh header. Every sequence word and the header's generation started again from 0.

A reader keeps its handle on the same file across a reinit. A slot read is accepted when the 64-byte record is byte-identical before and after the pixel read. So a read could take its first record from the old initialization and its second from the new one, find them equal (same uuid, version, extent and sequence word), and accept pixels from either. Nothing in the format distinguished the two initializations.

For the in-crate mmap reader, an in-place reinit was worse than an ABA. On Unix, `set_len(0)` under a live mapping raises SIGBUS when the reader touches a page past the new end. On Windows, `SetEndOfFile` fails with `ERROR_USER_MAPPED_FILE` while any process maps the file, so the reinit fails.

## Options considered

- **(a) A per-init nonce in the header.** Readers re-read it around each slot read. This is a format change (v3), so old readers would see every file as a miss until they shipped in lockstep. It catches the ABA probabilistically, and it leaves the SIGBUS and the Windows truncation failure in place.
- **(b) Reinit by replacement.** Build a new file and rename it over the path. No format change. Every file is initialized exactly once, so the ABA cannot happen.

Spacedrive chose (b), with no in-place fallback and no nonce+rename fallback.

## What was built: (b)

`crates/pvcache/src/reinit.rs`, called from the writer's open when a file cannot be adopted, or when there is no file at all:

1. Create `<path>.reinit-<uuid v7>` in the same directory with `create_new`.
2. Write the header page, `set_len` to the full length (sparse past the header), then **`sync_all` the temp file**.
3. `std::fs::rename` the temp file over the path.
4. On Unix, **`sync_all` the parent directory**. Windows has no std path for this; NTFS journals the rename as metadata.

The writer then maps the new file through the handle it created. The adopt path and growth are unchanged: growth only extends a file and never resets a word.

**Invariant:** every file is initialized exactly once. A reader holding the old file reads only that file's one initialization: its tiles, or misses. No byte from the new initialization ever appears through an old handle, because the writer never writes the old file again. A reader opened after the rename sees the new file.

### Failure semantics

These are distinct cases and the caller can tell them apart:

- **Failure before or at the rename** (temp create, header write, `set_len`, temp `fsync`, or the rename itself) returns `Error::Replace`. The temp file is deleted, and the old file at the path is unchanged and still valid. There is no in-place fallback.
- **The rename succeeds, then the directory `fsync` fails (Unix)** returns `Error::ReplacedNotDurable`. The new file is already published at the path, so there is nothing to roll back. It stays in service, and the old file is not restored. The error means the rename may not survive a power loss. If it doesn't, the next open finds the old file, which still does not validate, and replaces it again.
- **Another writer holds the lock** returns `Error::NotExclusive`, and nothing is created or removed.

### Writer lock and stray-file cleanup

- **Writer entry points.** `Pvcache::open_or_create` and `Pvcache::open_or_create_with_capacity` are the only ways to get a writer; the first calls the second, which takes the lock before it opens, cleans up or replaces anything. `write`, `grow` and `flush` act only on a handle that already went through it, and none of them creates, renames or removes a file. Readers (`PvcacheReader`, the native `CacheFile`) never touch the lock.
- **Which lock, held by whom.** `Pvcache` takes a non-blocking exclusive lock (`File::try_lock`, which is `flock` on Unix and `LockFileEx` on Windows) on the sibling `<path>.lock` at open, and holds it for the life of the handle. The OS releases it when the process exits or crashes. The lock file itself is never replaced, truncated or removed by any code path, so its identity is stable: every writer of the path locks the same inode, and no writer can hold a lock on an unlinked old lock file while another locks a new one. The lock is non-blocking: a writer that finds it held does not wait. It refuses with `Error::NotExclusive` before it opens, cleans up or replaces anything, whether it would adopt a valid file, reinitialize one or create one, so the lock covers every writer entry point.
- **Cleanup runs only under that lock.** At open, before any replacement, a writer that holds the lock deletes the files in the cache's directory whose names start with `<file name>.reinit-`. Nothing broader is matched: `thumbs.pvcache.reinitx`, `other.pvcache.reinit-1` and `thumbs.reinit-1` are all left alone. Temp files are created only by a lock holder, and the lock holder is the only live writer, so any temp file it finds was left by a writer that no longer exists.
- **Without the lock, no cleanup.** If the lock is held by another handle, the open is refused with `Error::NotExclusive` and no cleanup runs, adopt included. If the lock file cannot be opened or locked at all (a filesystem without locking), cleanup is skipped and replacement proceeds under the caller's existing single-writer contract.

### Windows

std opens every file with `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, and both readers open through std. `std::fs::rename` tries `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` first. If that fails with `ERROR_ACCESS_DENIED`, it retries with `FileRenameInfoEx` and `REPLACE_IF_EXISTS | POSIX_SEMANTICS`. A reader that opened without delete sharing would block the rename. `reinit_replaces_a_file_held_open_and_mapped` runs in the Windows unit job; if it fails there, that is reported back to Spacedrive and sd-native, with no fallback added.

### Compatibility

The format is unchanged. Old readers (the main mmap reader, and the #3533 positional reader pinned to v2) get the guarantee without any change. `a_file_from_the_pre_replacement_writer_reads_and_adopts` opens `crates/pvcache/tests/fixtures/v2-pre-replacement.pvcache`, which the writer at main `0f01b6006` wrote. The reader reads it, and the new writer adopts it and keeps writing to it.

### Following the new file

A reader still on the old file reads it consistently, but stale or missing tiles cost liveness until it moves to the new one. The native reader's size, change-time and creation-time checks become hints for following the path only; they no longer have to close the ABA.

**The in-crate mmap reader follows the path (SD-175).** The design is in the module docs of `crates/pvcache/src/reader.rs`. In short:

- **Bounded periodic check.** At most once per `FOLLOW_INTERVAL` (1 s of the reader's clock, which tests inject), the first `get` or `lookup` after the interval compares the identity of the file at the path with the identity of the mapped file. It runs on hits and misses alike, so a reader whose lookups keep hitting at an unchanged generation still follows. A miss triggers no earlier check. Between checks a lookup reads the clock (`Instant::now`) and makes no file system call.
- **Identity.** On Unix, `dev` + `ino`. On Windows, the volume serial number and 128-bit file id from `GetFileInformationByHandleEx(FileIdInfo)`, falling back to `GetFileInformationByHandle`'s 64-bit index on file systems without `FileIdInfo`. The path is opened with `FILE_READ_ATTRIBUTES` and std's full sharing, so it never blocks the writer's rename. std's `MetadataExt::file_index` / `volume_serial_number` are unstable on the pinned 1.97.1, so these are Win32 calls through `windows-sys` 0.52, which both lockfiles already carried for sd-core. That adds a dependency edge but no new crate or version. No timestamp is used.
- **Validate, then swap.** A changed identity opens the path, maps the file, validates its header and length, and indexes every published slot, all off to the side. Only then is the new mapping and index assigned in one move under `&mut self`. Every read copies into a caller-owned buffer, and lookups take `&mut self`, so no reference into the old mapping survives the swap.
- **Bad replacement.** If the path is missing, the file is unreadable (open, stat or map fails), or it is malformed (bad magic, stride/geometry mismatch, shorter than its header or capacity, empty or half written), the reader keeps serving the old mapping, stale but consistent, never swaps, never panics, and retries only at the next interval.

### Cost

The new file is as sparse as before. The old file's blocks stay allocated until its last reader closes it. On filesystems without sparse files (FAT, exFAT), both files occupy their full length for that window. A reinit adds a file create, two `fsync`s, a rename and a directory scan.

## Tests (`cargo test -p sd-pvcache`)

The hooks are deterministic. A test-only, thread-local step hook in `reinit.rs` fires at `TempCreated`, `TempSynced`, `Rename` (before the rename) and `DirSync` (after the rename, before the directory sync). There are no sleeps.

- `a_read_spanning_a_reinit_stays_on_the_old_init`: a positional seqlock read whose record reads straddle a full reinit, and a rewrite of the same key at the same slot, version and sequence. The test asserts that the new record is byte-identical to the old one, which reproduces the ABA. The old handle's two record reads still match and its pixels are old. A mapped reader also stays on the old init, and a fresh open reads the new tile.
- `reinit_replaces_a_file_held_open_and_mapped`: a mapped `PvcacheReader` and a positional `File` are open across the rename. The rename succeeds, both handles read the old init, and a fresh open reads the new one.
- `a_reinit_interrupted_at_each_step_leaves_the_old_or_the_new_file`: a panic at each step, for an old file that is either valid-but-other-envelope or corrupt. At every step the path names the old or the new file, and a held reader keeps the old init. The next open removes the stray temp file.
- `a_failed_rename_leaves_the_old_file`: `Error::Replace` is surfaced, the temp file is removed, the old file is valid at the path, and a retry succeeds.
- `a_failed_directory_sync_keeps_the_new_file`: `Error::ReplacedNotDurable` is surfaced, the new file is in service with no rollback, and the next open adopts it.
- `abandoned_temps_are_removed_only_under_the_writer_lock`: while another handle holds `<path>.lock`, no cleanup runs and the reinit is refused. Once the lock is released, only `<path>.reinit-*` is removed.
- `a_file_from_the_pre_replacement_writer_reads_and_adopts`: the compatibility test described above.
- `a_competing_writer_cannot_reinitialize_under_a_live_writer`: with a live writer holding the lock, a second writer of the same path that needs a reinit gets `Error::NotExclusive`, removes no temp file, and the first writer keeps writing to the file in service. The lock file's identity (device and inode on Unix) is unchanged.
- `a_competing_writer_cannot_adopt_under_a_live_writer`: with a live writer holding the lock on a valid file, a second writer that would adopt it gets `Error::NotExclusive`, removes no temp file, and leaves the file's bytes and identity unchanged. Once the first writer drops, the next writer adopts the file and writes to it.
- `the_lock_is_released_when_its_writer_process_dies`: restart and reacquisition. The test binary re-runs itself as a child (`lock_holder_child`, ignored in normal runs) that takes the lock and blocks; the parent reads the child's marker line, checks that a writer is refused, kills the child, waits for it, and then takes the lock, removes the dead writer's stray temp and reinitializes. A writer dropped normally also releases it. The parent blocks on the child's output and exit. Windows may release the lock slightly after the exit, so the reacquisition retries only while the lock is contended, with a short backoff and a 10 s deadline; any other error fails at once, and success is always the lock being taken. On Windows the identity check falls back to the lock file existing, since std exposes no stable file id there.

All of these run in the Windows unit job (`cargo test --locked -p sd-pvcache`); none is ignored or cfg-skipped on Windows except the child helper, which is ignored everywhere and run explicitly by its parent.

## The native reader (`apps/native/crates/thumbs`, after #3533)

The positional reader is unchanged in what it reads and how; no format or protocol change reached it. What changed is what it relies on. Each handle now carries exactly one initialization, because the writer never writes a replaced file again, so a read through a handle opened before a reinit serves that file's tile whole or misses. The reader's size, change-time and creation-time checks, the Windows creation-time key, and the fresh-handle content comparison stay, as path-following hints, and as the only defense against a daemon from before SD-174 that still reinitializes in place. The module docs in `cachefile.rs` say so.

Native regression tests (`cargo test -p sd-native-thumbs`, which runs in the Native thumbs (windows) job of Client CI as well as on macOS and Linux):

- `cachefile::tests::a_read_spanning_a_replacement_reinit_keeps_the_old_init_or_misses`: a replacement and a rebake of the same uuid, slot, version and sequence word land mid pixel read. The new file's record is byte-identical to the old one's. The read serves the old tile whole or misses with `FileChanged`, never a byte of the new one; the old handle keeps serving the old tile; `current()` then reports the path moved, and a reopened handle serves the new tile.
- `tiles::tests::a_replacement_during_a_batch_keeps_the_old_tiles_then_serves_the_new`: a replacement lands mid batch; every read serves the old tile whole or misses, and the next `refresh()` reopens and serves the new tiles.
- The in-place tests remain, renamed to say they model a daemon from before SD-174 (`an_older_daemons_reinit_in_place_mid_read_is_caught_by_the_change_time`, macOS only as before, and the same-generation reindex tests).

## The seqlock writer's ordering (Part A)

Before the change, `write_slot` (`crates/pvcache/src/layout.rs`) made the sequence word odd with `fetch_add(1, Acquire)`, with no release fence before the field and pixel stores. In the C++/Rust model, an acquire RMW orders later accesses only after its *load*. Nothing kept the later stores from becoming visible before the odd value, and the reader's `fence(Acquire)` after its copy had no release on the writer side to synchronize with before the final even store. A reader could copy new bytes while seeing the old even word on both samples.

**Repair:** `fetch_add(1, Relaxed)`, then `fence(Release)`, then the fields and pixels, then `store(even, Release)`. This is the standard seqlock writer, and it pairs with the acquire fences in `read_slot`. The repair is local to `write_slot`. `rebuild_index`'s odd→even store runs under exclusive access at open and is unchanged.

### Evidence, and what it does not show

- **Model source:** `crates/pvcache/tests/seqlock_model.rs` (`#![cfg(miri)]`, so normal runs compile nothing). It mirrors the atomic accesses and fences of `write_slot` and `read_slot` in order. Because Miri reports the deliberate plain-byte race as a data race before any weak-memory effect appears, the plain record and pixel accesses are modeled as relaxed atomics. That is a modeling choice the reviewer should check. One writer thread does 3 writes; the main thread does 6 reads. A read is torn when it is accepted with pixels that disagree with its record's version.
- **Toolchain:** `rustc 1.103.0-nightly (6f5af70d5 2026-12-25)`, `miri 0.1.0 (6f5af70d54 2026-12-25)`, aarch64-apple-darwin. The repo's pinned 1.97.1 is unchanged; nightly is used only for this command.
- **Command:**
  ```text
  MIRIFLAGS="-Zmiri-many-seeds=0..2000 -Zmiri-many-seeds-keep-going" \
    cargo +nightly miri test -p sd-pvcache --test seqlock_model -- --ignored the_original
  MIRIFLAGS="-Zmiri-many-seeds=0..2000 -Zmiri-many-seeds-keep-going" \
    cargo +nightly miri test -p sd-pvcache --test seqlock_model -- the_fixed_writer
  ```
- **Seeds 0..2000, outcomes:**
  - The original ordering, as modeled, accepted a torn read on **98 of 2000** seeds (`98/2000 SEEDS FAILED`).
  - The repaired ordering failed on **0 of 2000** seeds.
- **Provenance.** Attempt 1 reported 149 of 2000 failing seeds for the original ordering (0 for the fixed one) from an ad hoc model that was not checked in, so it cannot be rerun. Attempt 2 wrote the checked-in model above and got 98 of 2000; attempt 3 reran it on the same toolchain on 2026-12-26 and got 98 of 2000 again, and 0 of 2000 for the fixed writer. The counts differ because they come from different programs: the number of failing seeds depends on the model's shape (thread count, writes, reads, retries, how many locations stand in for the pixels), which changes which interleavings Miri's scheduler and weak-memory emulation explore for a given seed. A count is not a measure of how likely a torn read is on hardware, and the two numbers are not comparable. What both models show is the same qualitative result: the original ordering admits an accepted torn read under the Rust memory model as Miri emulates it, and the repaired ordering produced none in the seeds tried. 149 is kept here as the historical figure; 98 is the reproducible one.
- **What the model does and does not capture.** It reproduces the order and orderings of every atomic access and fence in `write_slot` and `read_slot`. It does not model the real code's plain (volatile) byte accesses as non-atomic: they are relaxed atomics, which Miri treats as race-free, so the model cannot surface undefined behavior from the plain-byte race itself; the real code relies on the usual seqlock argument that racy bytes are only kept after the sequence re-check. It does not model the mmap or another process: Miri runs threads in one address space. It also does not model the native positional reader, whose `read_at` copies go through the kernel. The old-versus-fixed comparison is sound in that both runs use the identical reader and harness and differ only in the writer's first two lines. The fresh reviewer is asked to check these points.
- **Limits:** Miri's weak-memory emulation is incomplete. It does not produce every behavior the model allows, so 0 of 2000 is not a proof of correctness. A 20-second hardware stress run on an M2 Ultra reproduced no torn read with either ordering. The AArch64 instruction the original compiled to does not establish the fix either way; the argument rests on the language memory model.
