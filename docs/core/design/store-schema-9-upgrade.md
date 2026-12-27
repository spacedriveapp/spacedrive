# Store schema 9: identity holds, the pre-upgrade backup, and rollback

> **Status:** Ships with SD-186 (SD-182 Card 1). It must land before #3541,
> which starts storing pre-1970 modified times as negative milliseconds.

## Why schema 9 exists

Before #3541, a file modified before 1970 was stored with `mtime = 0`. After
#3541 the same file is observed with a negative mtime. When such a file has
moved, the walk pairs it with its old record by inode and size, but the
mtimes differ (`0` against a negative value), so without schema 9 the old
record would be swept as gone, taking its tags, overlays and decisions with
it.

Schema 9 adds `identity_hold` and `identity_alias`. A record whose stored
mtime is exactly `0`, whose size is at least 0 and whose inode matches
another record that has the same size and a negative mtime is **held**
instead of deleted. Someone then merges it into the new record or discards
it (`sd file holds list | merge | discard`). Holds are never deleted. They
end as `merged` or `discarded` tombstones.

**Coverage limit.** A hold needs an inode to pair the two records. Where the
filesystem reports none (some network and FAT volumes, and the watcher's own
stat on some platforms), a legacy pre-1970 file that moves is removed as it
was before. Identity protection is not universal.

## The pre-upgrade backup

Before any migration writes to a store older than schema 9, whatever its
starting version, the store crate:

1. takes `BEGIN IMMEDIATE` on the connection that will migrate and re-reads
   `user_version` under the lock;
2. measures every table (row count and an order-independent digest), the
   schema, `user_version`, `_schema` and `_revision`;
3. checks free space;
4. on a second connection, runs `VACUUM INTO` to a unique, dot-prefixed temp
   sibling (the live `data.db` and its WAL are never copied as raw files);
5. verifies the copy with `integrity_check` and the same measurement;
6. fsyncs the copy, renames it to `data.pre-schema-9.db` and fsyncs the
   directory, then writes `data.pre-schema-9.manifest.json` the same way,
   recording the store's actual starting version;
7. migrates on the same connection, inside the same transaction.

Any failure is `BackupFailed` and rolls the transaction back. The store keeps
the version it started at, and no intermediate version is ever written. An
existing backup is reused only when its manifest verifies and the current
measurement matches it. Anything else is renamed aside, never deleted or
overwritten.

`decisions.db`, `text.db` and `vectors.db` are not copied. No migration
writes them, and their rows are derived data.

## Rollback (keeps the schema-9 store)

1. Stop Spacedrive.
2. In the source's store directory, rename `data.db`, `data.db-wal` and
   `data.db-shm` to `data.schema-9.<unix-ms>.db` (and `-wal`, `-shm`).
   Rename them; never delete or overwrite.
3. Check `data.pre-schema-9.db` against its manifest: its length and blake3
   must match `file_len` and `file_blake3`, and
   `PRAGMA integrity_check` must return `ok`.
4. **Copy** `data.pre-schema-9.db` to `data.db`. Copy rather than move, so
   the backup stays.
5. Start the older build. It must be from 2026-10-06 (#3112) or later.

What rollback costs: store writes made after the upgrade (tags, overlays,
holds and their resolutions) are not in the restored store. They stay
readable in `data.schema-9.<unix-ms>.db`. Replicas and offline copies are
copies, and the owner's next delivery replaces them.

## Older builds and peers

- **Builds from #3112 (2026-10-06) onward** refuse a schema-9 store with no
  logical write. A writer opening one locally gets an error. A peer receiving
  a schema-9 replica refuses it and keeps its last good replica.
- **Peers that already shipped** cannot say why. The reason appears only in
  their log (`store schema version 9 is newer than this build's 8`), and they
  keep re-downloading on their capped backoff. The cap is 30 minutes, which
  is the longest wait between attempts, not a guaranteed minimum spacing.
  Nothing on the owner's side can change that.
- **Builds with schema 9** handle future skew explicitly: a newer replica is
  `FetchError::UpgradeRequired`, the refused generation is not downloaded
  again, and `sources.list` reports `replica_upgrade_required`.
- **Builds before #3112 are unsupported.** They have no newer-version check,
  and how they would treat a schema-9 store is unknown. Builds before
  2026-10-06 (#3112) must not open stores touched by this build.

No migration is run against live stores as part of SD-186. It ships code
only.
