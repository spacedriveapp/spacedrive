# Worktree snapshot scheduler

Status: built (`core/src/service/snapshotter/`). Nothing registers entries
yet, so the service is inert in a running daemon. The binding layer will
call `register`, `flush` and `status`.

## What it does

The scheduler decides when a registered git worktree is captured, runs the
capture from `worktree-snapshots.md`, and answers `flush`. A flush returns
only when every change on disk before the call is durable at the store.

Each entry is one task fed by a command channel. Captures of one entry never
overlap, and every ordering rule comes down to the order commands arrive in.

## Cadence

| Rule | Behavior |
|---|---|
| Debounce | A capture runs 5 s after the last change. |
| Maximum interval | A capture runs at most 30 s after the first change of a dirty period, however often changes arrive. |
| Busy | A change during a capture opens a new dirty period at the time of that change, and a second capture follows. |
| Forced | A new commit, a branch switch, sleep and a flush capture at once. A forced request during a capture queues one follow-up. |
| Startup | A newly registered entry is captured at once with the `startup` trigger. Nothing is journaled, so a restart costs one capture. |
| Cap | At most 2 captures run at a time across all entries. Captures the cadence starts get up to 500 ms of random delay, so entries that changed together do not capture together. |

Deadlines use the monotonic clock, so a wall clock jump does not move them.

## What marks an entry dirty

The scheduler runs its own file watcher over each worktree and over git
directories that sit outside it, as in a linked worktree. Events are
filtered before they reach an entry:

- Paths under a directory the last capture reported as ignored, such as
  `target/`, are dropped. A build that rewrites thousands of files causes no
  capture.
- Paths that match a scratch glob are dropped.
- In the git directory, only state a snapshot holds counts: `HEAD`, the
  index, refs, `packed-refs`, `logs/HEAD`, `shallow` and the state files of
  an operation in progress. Objects, `*.lock` files and `gc.log` are dropped.
- A change to `HEAD`, a ref, `packed-refs` or `logs/HEAD` makes the scheduler
  read `HEAD` with read-only git. A new commit or a new branch captures at
  once. A change to `refs/remotes/` alone, as after a fetch or push, only
  marks the entry dirty.

## Flush

- A capture already running when `flush` is called does not count, since it
  may have started before the caller's last write. The next one does.
- Concurrent flushes share captures. Ten callers cause at most two.
- A capture reads the disk itself, so a write the watcher has not reported
  yet is still covered.
- The order is capture, upload, head commit, then the store's barrier. The
  caller gets a receipt only after the barrier.
- An unchanged worktree still gets a fresh capture, which reports
  `unchanged` and commits nothing.
- If a file changed while it was read, the flush captures again.
- A flush with `require_complete` fails with `Incomplete` when the snapshot
  left something out. A handoff uses it.
- An unreachable store makes the flush wait until its deadline and fail with
  `Timeout`. The entry stays dirty and the next successful capture covers it.

## Failures

| Store answer | Result |
|---|---|
| Unreachable | Retry after 1 s, doubling to 60 s. The entry stays dirty. One `Error` event per outage. |
| Stale epoch, epoch skip, not holder, conflict | The entry is fenced. Nothing is captured and every flush fails with `Fenced` until `resume`. A retry cannot win back authority, so there is no retry loop. |
| Key unavailable | A hard error. No retry until the next change or request. |

`resume` should only follow verified proof that authority is back on this
device. Nothing calls it yet.

## Authority epoch

Each entry carries an `EpochSource` read before every capture. `SpaceEpoch`
reads the space's stored `authority_epoch`, so an advance made on this
device fences the next head written under the old one. `FixedEpoch` serves
entries outside any space.

## Sleep

`power::SystemPower` delivers a notice before the machine sleeps. The
scheduler flushes every entry within the notice's budget, then
acknowledges. Sleep proceeds either way.

- macOS: IOKit system power notifications on a dedicated run loop thread.
  The budget is 20 s, below the roughly 30 s macOS waits.
- Linux: a systemd-logind delay inhibitor and the `PrepareForSleep` signal.
  The budget is logind's `InhibitDelayMaxUSec` (5 s by default) less 500 ms.
- Other platforms: no notices. The log says so once.

Power notices start with the first registered entry, so a daemon with no
entries holds no inhibitor.

## Wire operations

Both are unstable and answer "not registered" until something registers.

| Operation | Kind | Result |
|---|---|---|
| `worktree.snapshot.status` | query | The entry's state, dirty flag, last snapshot, pending bytes, store reachability and completeness. |
| `worktree.snapshot.flush` | action | A receipt with seq, epoch, head version and record id, once durable. |

## Not covered yet

- Registering entries, and persisting cadence, carry or scratch settings.
- A flush at daemon shutdown. `SchedulerConfig::shutdown_flush` exists and
  is off.
- Lighter or tighter cadence presets.
- Load shedding beyond the capture cap.
- Measured sleep budgets per platform, and Windows.
