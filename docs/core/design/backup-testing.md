# Backup store testing

The backup store writes to services you do not control, so its tests run
against real S3-compatible servers as well as an in-memory bucket. This page
says what runs where and how to run it yourself.

## Servers

CI runs every backup store suite against two servers:

- SeaweedFS 4.55, the server the other bucket suites already use.
- MinIO, from Chainguard's build. MinIO no longer publishes official images
  or binaries, so this is the maintained build we can pin.

Both images are pinned by digest in `scripts/dev-s3.sh`. The two servers
format ETags differently and enforce `If-Match` and `If-None-Match` in their
own code, so a store that parsed a tag or relied on one server's behaviour
fails on the other.

Each server gets two buckets. `spacedrive-test` keeps versions, which bucket
moves and deletes need. `spacedrive-test-plain` does not. The backup suites
use the plain bucket, because a delete on a versioned bucket leaves a delete
marker, and a test that lists or counts objects after deleting would see it.

## Running the suites locally

```bash
scripts/dev-s3.sh minio        # or: scripts/dev-s3.sh seaweedfs
# copy the export lines it prints, then:
cargo test -p sd-backup
cargo test -p sd-core --test backup_bucket_test -- --test-threads=1
```

The live suites skip with a reason when `SD_TEST_S3_ENDPOINT` is unset.
`SD_REQUIRE_S3=1`, which the script prints and CI sets, turns that skip into
a failure, so a missing server never passes silently.

Each live run writes under its own random prefix. CI runs the live backup
suite twice at once against one bucket to prove that two runs never see each
other's objects or heads.

## Fault injection

`sd-backup` has a `test-support` feature with wrappers for any
`ObjectBucket`, including the real one:

- `FaultBucket` fails a chosen request, or the n-th request of a kind. It can
  apply a write and then lose the response, add random latency, make objects
  look older than they are, hide creation times, or ignore write conditions
  the way a non-conforming server does. `age_matching` ages only keys that
  contain a given part, so a garbage collection test can age `objects/` past
  the grace window while leases keep their real ages.
- `RecordingBucket` records every request with its key, condition and body.
  Use it to count writes and to check that no plaintext reached the bucket.
- `FakeClock` moves the in-memory bucket's clock without sleeping.
- `unique_prefix` gives a test a key space no other run will pick.

The probe test uses `FaultBucket::ignore_conditions` on top of the real
server, which proves the probe catches the failure it exists for.

## Nightly soak

`.github/workflows/backup-soak.yml` runs each night and on demand. It sets
`SD_BACKUP_RACE_ITERATIONS=1000` and runs the commit races on the in-memory
bucket and on both live servers. A round with two winners, or a loser that
cannot commit next, fails the run. The live garbage collection suite runs
in the same job, including a collector that deletes reused chunks while an
upload stalls past its lease before committing.
