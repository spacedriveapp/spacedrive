# pvcache: reinitialization by replacement, and the seqlock writer's ordering

> **Status:** Built for SD-174 on PR #3534. Spacedrive agreed to option (b), reinit by replacement, at 03:20Z on 2026-12-26 (relayed by sd-native). The format is unchanged: `FORMAT_VERSION` stays 2. Whether Windows can rename over a file a reader holds open and mapped is settled by `reinit_replaces_a_file_held_open_and_mapped` in the Windows unit job of Core Tests.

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

- **Which lock, held by whom.** `Pvcache` takes a non-blocking exclusive lock (`File::try_lock`, which is `flock` on Unix and `LockFileEx` on Windows) on the sibling `<path>.lock` at open, and holds it for the life of the handle. The OS releases it when the process exits or crashes. The lock file itself is never replaced or removed.
- **Cleanup runs only under that lock.** At open, before any replacement, a writer that holds the lock deletes the files in the cache's directory whose names start with `<file name>.reinit-`. Nothing broader is matched: `thumbs.pvcache.reinitx`, `other.pvcache.reinit-1` and `thumbs.reinit-1` are all left alone. Temp files are created only by a lock holder, and the lock holder is the only live writer, so any temp file it finds was left by a writer that no longer exists.
- **Without the lock, no cleanup.** If the lock is held by another handle, cleanup is skipped and a reinit is refused with `Error::NotExclusive`. Adopting a valid file needs no temp files, so it still proceeds. The adopt path's exclusivity remains the caller's contract (the daemon owns the file), as before. If the lock file cannot be opened or locked at all (a filesystem without locking), cleanup is skipped and replacement proceeds under the caller's existing single-writer contract.

### Windows

std opens every file with `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, and both readers open through std. `std::fs::rename` tries `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` first. If that fails with `ERROR_ACCESS_DENIED`, it retries with `FileRenameInfoEx` and `REPLACE_IF_EXISTS | POSIX_SEMANTICS`. A reader that opened without delete sharing would block the rename. `reinit_replaces_a_file_held_open_and_mapped` runs in the Windows unit job; if it fails there, that is reported back to Spacedrive and sd-native, with no fallback added.

### Compatibility

The format is unchanged. Old readers (the main mmap reader, and the #3533 positional reader pinned to v2) get the guarantee without any change. `a_file_from_the_pre_replacement_writer_reads_and_adopts` opens `crates/pvcache/tests/fixtures/v2-pre-replacement.pvcache`, which the writer at main `0f01b6006` wrote. The reader reads it, and the new writer adopts it and keeps writing to it.

### Following the new file

A reader still on the old file does not move to the new one by itself. That costs liveness (stale or missing tiles until it reopens), not correctness. The in-crate mmap reader following the path is SD-175. The native reader's size, change-time and creation-time checks become hints for following the path only; they no longer have to close the ABA.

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
- Attempt 1's ad hoc model (149 of 2000 before, 0 after) was not kept. The checked-in model above replaces it, and its numbers are the reproducible ones.
- **Limits:** Miri's weak-memory emulation is incomplete. It does not produce every behavior the model allows, so 0 of 2000 is not a proof of correctness. A 20-second hardware stress run on an M2 Ultra reproduced no torn read with either ordering. The AArch64 instruction the original compiled to does not establish the fix either way; the argument rests on the language memory model.
