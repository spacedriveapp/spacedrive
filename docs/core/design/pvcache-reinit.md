# pvcache: making a reinitialization detectable by readers

> **Status:** Comparison for SD-174. The approach is not chosen yet: it needs Spacedrive's agreement, because the daemon is the only writer of `crates/pvcache`. Nothing in the format or in the writer's reinit path changes until then.

## The gap

`Pvcache::open_or_create_with_capacity` (`crates/pvcache/src/writer.rs`, the `None` arm of the `adopted` match) reinitializes a file it cannot adopt **in place**. That covers a file that is truncated, has bad magic, is an older format, or has another envelope. The writer calls `set_len(0)` and then `set_len(len)`, maps the file and stamps a fresh header. Every sequence word and the header's generation start again from 0.

A reader keeps a handle on the same inode across the reinit, and a slot read is accepted when its 64-byte record is byte-identical before and after the pixel read. So a read can take its first record from the old initialization, its pixels from the zeroed file or the new one, and its second record from the new one, and still find the two records equal: same uuid, version, extent and sequence word. Nothing in the format changes across a reinit and survives it.

Readers that hit this today:

- **The native client reader** on #3533 (`apps/native/crates/thumbs/src/cachefile.rs`). It reads by position and guards the gap with best-effort checks only: file size and change time, last-write time on Windows, and a creation-time identity on Windows.
- **The in-crate reader** `PvcacheReader` (`crates/pvcache/src/reader.rs`). The native app on main still uses it, and so do the daemon's tests. It maps the file. For this reader a reinit is worse than an ABA: `set_len(0)` on a file another process maps raises SIGBUS on Unix if that process touches a mapped page past the current end: between the two `set_len` calls that is every page, and afterwards it is every page past the new length when the old file had grown larger than the fresh one. On Windows, `SetEndOfFile` fails with `ERROR_USER_MAPPED_FILE` while any process maps the file, so the reinit fails and the daemon gets no writer for that volume.

When reinit happens: only at open, so in practice at daemon start, or when a volume's writer is first created, against a file left by an earlier run. A client that still holds that file from the previous run is exactly the case at risk.

## Options

### (a) A per-init nonce in the header

At each initialization the writer stores a random 64-bit value in a new header field. A reader reads the nonce before its first record read and again after its second, and refuses the tile if the two differ.

- **A read that spans a reinit.** Native reader: it is caught, as long as the nonce re-read comes after the second record read and the new header is stamped before any slot of the new init is published. That holds today, because the header is written before the first slot-count store. Two inits share a nonce with probability 2^-64. The cost is one extra 8-byte `pread` per tile, unless the header and record reads are combined. The in-crate mmap reader: the nonce catches the ABA but not the SIGBUS. The file is still truncated under a live mapping, so this reader still crashes on Unix, and on Windows the reinit still fails against any mapped reader.
- **Windows with open handles.** No rename is involved. The truncation is the problem, as described above: it fails with `ERROR_USER_MAPPED_FILE` while a mapping exists. The native reader on #3533 does not map, so its handles do not block the truncation.
- **Compatibility and versioning.** This is a format change, so `FORMAT_VERSION` goes to 3. The nonce fits in the reserved header space at offset 56, inside the 4096 reserved bytes, so the layout does not move. Old readers pin version 2 and reject v3 files as incompatible, which shows as a miss. So the native reader has to ship with the new check, or every thumbnail disappears until it does. New readers reject v2 files, and the writer reinitializes v2 files on the next open (the existing "older format" path). No migration is needed: the cache is disposable.
- **Crash consistency.** A crash between `set_len(0)` and the stamped header leaves a short or zeroed file. Readers miss: a short read, or bad magic. The next open reinitializes again. The file is never valid in a mixed state, but it does pass through a state that is neither old nor new. That state is invalid, so readers miss.
- **Cost.** No extra disk. A reinit takes the same time as today. One extra header read per tile, or a wider combined read.

### (b) Reinit by replacement

The writer never reinitializes a file in place. It creates a temporary file in the same directory (`thumbs.pvcache.reinit-<random>`), sizes it with `set_len` and stamps the header, then calls `rename` to move it over the path. The adopt path and growth are unchanged: growth only extends the file and never resets a word.

This gives the invariant **every inode is initialized exactly once**. Every byte any handle reads therefore belongs to that inode's single initialization, and the reinit ABA cannot happen. The guarantee does not depend on timestamps, nonces or reader checks.

- **A read that spans a reinit.** Native reader: its handle keeps the old inode, which nobody writes again because the writer has moved to the new file. Reads stay consistent with the old init: old tiles, or misses. To move to the new file, the reader has to notice the path now names another file. On Unix that is device and inode. On Windows it is the existing check that a freshly opened handle reads the same bytes, because std's stable API offers only creation time. Missing the switch costs liveness (staying on the old file), not correctness. The in-crate mmap reader gets the same guarantee, and the SIGBUS is gone too, because no mapped file is ever truncated. It does not notice the replacement today: the generation it polls belongs to the old inode, which never changes again. Following the path (comparing device and inode on a generation-check miss, or re-opening on a timer) is a liveness follow-up, not a safety one.
- **Windows with open handles.** std opens files with `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE` (library/std/src/sys/fs/windows.rs, 1.97.1). Both readers open through std, so their handles permit the target to be replaced. `std::fs::rename` first calls `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`. If that fails with `ERROR_ACCESS_DENIED` it retries with `SetFileInformationByHandle(FileRenameInfoEx, REPLACE_IF_EXISTS | POSIX_SEMANTICS)`, which replaces a target that is still open or mapped on NTFS from Windows 10 1709. Readers keep the old file until they close it, as on Unix. Two open questions need the Windows CI test: whether classic `MoveFileExW` replaces a target with a live mapped section, and whether the fallback covers a mapped target. A reader that opens without `FILE_SHARE_DELETE` would block the rename. No current reader does, and the module docs would require it. If the rename fails, the writer deletes the temporary file and reports the error, and the old file stays at the path.
- **Compatibility and versioning.** No format change and no version bump. Old readers (the main mmap reader, the #3533 reader pinned to v2) gain the guarantee without any change. Old files are adopted or replaced exactly as today. A reader built before the change behaves the same against a writer built after it.
- **Crash consistency.** `rename` is atomic on POSIX filesystems and NTFS. A crash before the rename leaves the old file at the path, untouched, plus a stray temp file. The next open removes stray `*.reinit-*` files for that path before it creates its own. A crash after the rename leaves the new file at the path. The path therefore always names either the old file or the new one, never a half-reinitialized file. Power loss after the rename can leave the new file unflushed. It then fails validation at the next open and is replaced again, and readers miss in the meantime. An `fsync` of the temp file's header page before the rename narrows this window cheaply.
- **Cost.** The new file is as sparse as today's: a header page, with the rest unwritten. The old file's blocks stay allocated until the last reader closes it. That file was unusable anyway, but it may be large if it had grown. On a filesystem without sparse files (FAT and exFAT), the old and the new file both occupy their full length for that window. That is about 604 MB per file at the default 1024 slots of 384 px. A reinit takes the same time as today, plus a file create, a rename and a directory scan.

## Comparison

| | (a) nonce | (b) replacement |
| --- | --- | --- |
| Reinit ABA, native reader | caught, probabilistically (2^-64) | impossible by construction |
| Reinit ABA, in-crate mmap reader | caught | impossible by construction |
| SIGBUS for mmap readers on reinit | still present | gone |
| Windows, mapped reader during reinit | truncation fails (`ERROR_USER_MAPPED_FILE`) | rename-over expected to work (POSIX semantics fallback); to be proven in Windows CI |
| Format change | v3, lockstep reader update | none |
| Old readers | see every v3 file as a miss | protected unchanged |
| Crash mid-reinit | invalid file at the path; readers miss | path names the old file or the new one |
| Extra disk | none | old inode until readers close it |
| Per-read cost | one extra header read per tile | none |
| Following the new file | automatic (same inode) | the reader must notice the path changed |

## Recommendation (pending Spacedrive)

**(b), replacement.** It closes the gap for every reader as it exists today, without a format bump or a lockstep client release. It also removes the SIGBUS that (a) leaves in place for mapped readers, and it turns crash consistency into "old or new". Its open risk is Windows rename-over against a mapped reader. The Windows CI test this card requires would settle that before merge. If Windows rename-over proves unreliable, the fallback is (a) plus (b): (b) where rename succeeds, and a nonce so that an in-place fallback stays detectable.

Once the chosen guarantee exists, the size and change-time stamp and the Windows creation-time identity in the native reader become best-effort hints for following the path only. Their comments must say so, and must not claim to close the ABA.

## Related: the seqlock writer's release fence

The #3533 review flagged a separate concern: `write_slot` made the sequence word odd with `fetch_add(1, Acquire)` and issued no release fence after it. This was checked against the real code before any fix was chosen:

- **Model.** An acquire RMW orders later accesses after its load half only. Nothing stops the later field and pixel stores from becoming visible before the odd value. The reader's `fence(Acquire)` after its copy needs a release on the writer side to synchronize with, and the only release was the final even store. So a reader could copy new bytes and still see the old even word on both samples.
- **Codegen.** On AArch64 (Apple M2 Ultra, rustc 1.97.1, `-O`) the odd bump compiles to `ldadda`, which has acquire semantics and no release.
- **Miri weak-memory litmus.** The test pairs the writer and reader exactly as `write_slot` and `read_slot` do, over 2,000 seeds. As written, 149 seeds accepted a torn snapshot: the read was accepted at sequence 0 and held new data. With `fetch_add(1, Relaxed)` and then `fence(Release)`, 0 seeds did. A 20-second hardware stress run on the same M2 saw no torn read either way, so the hardware run proves nothing on its own.

The fix is the standard seqlock writer: a relaxed odd bump, `fence(Release)`, the data, then the even store with release. It is local to `write_slot`, involves no format or protocol change, and covers both the in-crate reader and the native reader.
