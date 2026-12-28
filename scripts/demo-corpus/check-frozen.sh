#!/usr/bin/env bash
# Prove a build still opens the frozen public demo library.
#
#   check-frozen.sh <bin-dir> <work-dir>
#
# <bin-dir> holds sd-cli and sd-daemon built from this checkout. Downloads the
# release assets into <work-dir>/assets (kept if already there), verifies them
# against the digests pinned in expectation-schema8.json, unpacks a writable
# copy and runs the build's daemon on it. The fixed content must be there
# before and after a restart, and the copy's store must reach the build's
# schema, leaving a sound schema 8 backup when that is an upgrade.
#
# SD_DEMO_BASE overrides where the assets are downloaded from.
# SD_DEMO_INSTANCE (default demo) renames the copy's instance, which picks the
# daemon's port, for a machine that is already running one.
set -euo pipefail

BIN=$(cd "${1:?bin dir}" && pwd)
mkdir -p "${2:?work dir}"
WORK=$(cd "$2" && pwd)
HERE=$(cd "$(dirname "$0")" && pwd)
BASE=${SD_DEMO_BASE:-https://github.com/spacedriveapp/spacedrive/releases/download/demo-library}
INSTANCE=${SD_DEMO_INSTANCE:-demo}
# 180 is a diagnostic ceiling, not a measured healthy limit: fast stops took 1
# to 3 seconds. SD-197 tracks the slow ones.
STOP_WARN=60
STOP_LIMIT=180
# How long the `sd stop` client gets to end by itself once the wait for the
# daemon is over, then again after TERM and after KILL.
CLIENT_GRACE=5
ASSETS="$WORK/assets"
COPY="$WORK/copy"
DATA="$COPY/demo-library/data"
CORPUS="$COPY/demo-library/corpus"
for binary in sd-cli sd-daemon; do
  [ -x "$BIN/$binary" ] || { echo "no $BIN/$binary" >&2; exit 1; }
done

expect() { python3 "$HERE/expect.py" "$@"; }
sd() { "$RUN/sd-cli" --data-dir "$DATA" --instance "$INSTANCE" "$@"; }

mkdir -p "$ASSETS"
for name in demo-library.tar.gz demo-library.tar.zst manifest.json; do
  [ -f "$ASSETS/$name" ] && continue
  curl -fsSL --retry 3 -o "$ASSETS/$name.part" "$BASE/$name"
  mv "$ASSETS/$name.part" "$ASSETS/$name"
done
expect assets "$ASSETS"

[ -d "$COPY" ] && chmod -R u+w "$COPY"
rm -rf "$COPY"
mkdir -p "$COPY"
tar -xzf "$ASSETS/demo-library.tar.gz" -C "$COPY"
[ "$INSTANCE" = demo ] || mv "$DATA/instances/demo" "$DATA/instances/$INSTANCE"
chmod -R a-w "$CORPUS"

# `sd start` leaves the daemon detached and drops its exit status. It runs the
# sd-daemon beside the CLI, so a copy of the CLI beside this launcher keeps a
# parent that waits for the real daemon and records how it ended. That record
# is about this daemon only, whatever happens to its PID.
RUN=$(mktemp -d "$WORK/run.XXXXXX")
cp "$BIN/sd-cli" "$RUN/sd-cli"
ln -s "$BIN" "$RUN/bin"
cat >"$RUN/sd-daemon" <<'LAUNCHER'
#!/usr/bin/env bash
run=$(dirname "$0")
touch "$run/started"
"$run/bin/sd-daemon" "$@"
status=$?
echo "$status" >"$run/exit.part"
mv "$run/exit.part" "$run/exit"
exit "$status"
LAUNCHER
chmod +x "$RUN/sd-daemon"

daemon_logs() {
  echo "--- daemon log" >&2
  find "$DATA" -path '*logs*' -type f -exec tail -n 20 {} + >&2 || true
}
# The core logs this line last. It marks that the shutdown steps ran, not that
# everything closed: the core only logs some close failures and carries on.
# Exit status 0 is not enough either: the daemon also returns 0 on SIGTERM and
# on a failed shutdown.
completed_shutdowns() {
  cat "$DATA/instances/$INSTANCE/logs/"daemon.log* 2>/dev/null |
    grep -c 'sd_core: Spacedrive Core shutdown complete' || true
}
# The PID of the `sd stop` client that has not been reaped yet, if any.
client=
# Asks this shell's job table, so another process that got the PID never counts.
client_running() {
  local pid
  for pid in $(jobs -pr); do
    [ "$pid" = "$client" ] && return 0
  done
  return 1
}
# Ends and reaps the client within three grace periods, and says how it ended.
# Fails if it outlived KILL. It is only waited for once it is known to be gone.
end_client() {
  local began=$SECONDS step signal sent="" status=0
  for signal in none TERM KILL; do
    if [ "$signal" != none ]; then
      sent="$sent $signal"
      kill -"$signal" "$client" 2>/dev/null || true
    fi
    step=$SECONDS
    while client_running && [ $((SECONDS - step)) -lt "$CLIENT_GRACE" ]; do
      sleep 1
    done
    client_running || break
  done
  if client_running; then
    echo "stop client: still running $((SECONDS - began))s after the daemon wait ended, sent$sent, gave up"
    client=
    return 1
  fi
  wait "$client" || status=$?
  client=
  if [ -n "$sent" ]; then
    echo "stop client: had to be terminated, sent$sent, exit status $status, $((SECONDS - began))s after the daemon wait ended"
  else
    echo "stop client: exit status $status, $((SECONDS - began))s after the daemon wait ended"
  fi
}
# Succeeds only once the daemon has exited, and in order.
stop() {
  local began before elapsed exited client_ended status outcome
  [ -f "$RUN/started" ] || return 0
  if [ -f "$RUN/exit" ]; then
    rm "$RUN/started"
    status=$(cat "$RUN/exit")
    echo "stop-request wait: 0s (daemon exited before request), exit status $status"
    echo "the daemon exited before it was asked to stop, status $status" >&2
    daemon_logs
    return 1
  fi
  before=$(completed_shutdowns)
  began=$SECONDS
  # Not through sd(): $! would be a subshell, and ending that leaves the CLI.
  "$RUN/sd-cli" --data-dir "$DATA" --instance "$INSTANCE" stop >/dev/null 2>&1 &
  client=$!
  while [ ! -f "$RUN/exit" ] && [ $((SECONDS - began)) -lt "$STOP_LIMIT" ]; do
    sleep 1
  done
  elapsed=$((SECONDS - began))
  # Settled here: an exit while the client is ended below is past the limit.
  exited=no
  [ ! -f "$RUN/exit" ] || exited=yes
  rm "$RUN/started"
  # No late stop request may reach the next daemon, however this one ended.
  client_ended=yes
  end_client || client_ended=no

  if [ "$exited" = no ]; then
    outcome="still running, gave up"
  else
    status=$(cat "$RUN/exit")
    if [ "$status" != 0 ]; then
      outcome="failed, exit status $status (above 128 is a signal)"
    elif [ "$(completed_shutdowns)" -le "$before" ]; then
      outcome="failed, exit status 0 but the core did not finish shutting down"
    elif [ "$client_ended" = no ]; then
      outcome="failed, exit status 0 but the stop client is still running"
    else
      outcome="orderly, exit status 0"
    fi
  fi
  echo "daemon stop: ${elapsed}s, $outcome"
  if [ "$elapsed" -gt "$STOP_WARN" ]; then
    if [ "${GITHUB_ACTIONS:-}" = true ]; then printf '::warning::'; else printf 'WARNING: '; fi
    echo "SD-197: slow daemon shutdown, ${elapsed}s (over ${STOP_WARN}s): $outcome"
  fi
  case $outcome in orderly*) return 0 ;; esac
  echo "the daemon did not stop in order: $outcome" >&2
  daemon_logs
  return 1
}
finish() {
  status=$?
  # A failed stop has already printed the log and removed "started".
  if [ "$status" != 0 ] && [ -f "$RUN/started" ]; then daemon_logs; fi
  # Left only when a signal ended the script inside stop.
  [ -z "$client" ] || end_client || true
  stop || true
  chmod -R u+w "$COPY" 2>/dev/null || true
  rm -rf "$RUN"
}
trap finish EXIT

start() {
  rm -f "$RUN/exit"
  sd start --no-default-sources
  [ -f "$RUN/started" ] || { echo "another daemon already answers for $INSTANCE" >&2; return 1; }
  for _ in $(seq 60); do sd status >/dev/null 2>&1 && return 0; sleep 1; done
  echo "the daemon did not answer" >&2
  return 1
}

check() {
  echo "=== $1"
  expect content --cli "$BIN/sd-cli" --data-dir "$DATA" --instance "$INSTANCE" --corpus "$CORPUS"
}

start
sd sources relocate "Demo Home" "$CORPUS"
check "first open"
stop
expect schema --instance-dir "$DATA/instances/$INSTANCE"
start
check "after a restart"
stop
expect schema --instance-dir "$DATA/instances/$INSTANCE"
expect assets "$ASSETS"
echo "FROZEN LIBRARY CHECK PASSED"
