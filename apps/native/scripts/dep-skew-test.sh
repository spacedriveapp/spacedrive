#!/usr/bin/env bash
# Tests the sync check in dep-skew.sh against scratch manifests in a temp dir.
# Touches no tracked file. Needs python3 >= 3.11, jq and bash; no cargo.
set -uo pipefail

script="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/dep-skew.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
pass=0
failed=0

# Scratch layout mirrors the repo: $tmp/Cargo.toml and $tmp/apps/native/Cargo.toml.
mkdir -p "$tmp/apps/native" "$tmp/crates/shim" "$tmp/apps/native/crates/shim"

# run <root deps> <native deps> [extra native lines]: sets $out and $code.
run() {
  printf '[workspace.dependencies]\n%s\n' "$1" > "$tmp/Cargo.toml"
  printf '[workspace.dependencies]\n%s\n%s\n' "$2" "${3:-}" > "$tmp/apps/native/Cargo.toml"
  out=$(DEP_SKEW_SYNC_ONLY=1 DEP_SKEW_ROOT_MANIFEST="$tmp/Cargo.toml" \
    DEP_SKEW_NATIVE_MANIFEST="$tmp/apps/native/Cargo.toml" bash "$script" 2>&1)
  code=$?
}

expect() { # <name> <wanted exit code>
  if [ "$code" -eq "$2" ]; then
    pass=$((pass + 1)); echo "ok   $1 (exit $code)"
  else
    failed=$((failed + 1)); echo "FAIL $1: wanted exit $2, got $code"; echo "$out"
  fi
}

G='https://github.com/example/x'
run 'anyhow = "1.0.94"' 'anyhow = { package = "anyhow2", version = "1.0.94" }'; expect "package rename" 1
run "x = { git = \"$G\", rev = \"aaa\" }" "x = { git = \"$G\", rev = \"aaa\" }"; expect "identical git+rev" 0
run "x = { git = \"$G\" }" "x = { git = \"$G-other\" }"; expect "git url mismatch" 1
run "x = { git = \"$G\", rev = \"aaa\" }" "x = { git = \"$G\", rev = \"bbb\" }"; expect "rev mismatch" 1
run "x = { git = \"$G\", branch = \"main\" }" "x = { git = \"$G\", branch = \"dev\" }"; expect "branch mismatch" 1
run "x = { git = \"$G\", tag = \"v1\" }" "x = { git = \"$G\", tag = \"v2\" }"; expect "tag mismatch" 1
run 'x = { version = "1", registry = "a" }' 'x = { version = "1", registry = "b" }'; expect "registry mismatch" 1
run 'x = { path = "crates/shim" }' 'x = { path = "crates/other" }'; expect "path mismatch" 1
run 'x = { path = "crates/shim" }' 'x = { path = "crates/shim" }'; expect "same relative path text, different targets" 1
run 'x = { path = "crates/shim" }' 'x = { path = "../../crates/shim" }'; expect "paths written differently, same target" 0
run 'x = { path = "crates/shim" }' 'x = { path = "./../native/../../crates/shim/" }'; expect "path with dot segments" 0
run 'x = "1.0"' 'x = { version = "1.0" }'; expect "shorthand vs table" 0
run 'x = { version = "1" }' 'x = { version = "1", package = "x" }'; expect "missing package vs explicit same-name" 0
run 'x = { version = "1", default-features = true }' 'x = { version = "1" }'; expect "default-features absent vs true" 0
run 'x = { version = "1", features = ["a", "b"] }' 'x = { version = "1", features = ["b", "a"] }'; expect "feature order" 0
run 'x = { version = "1", features = ["a"] }' 'x = { version = "1", features = ["b"] }'; expect "feature mismatch" 1
run 'uuid = "1.10"' 'uuid = "1.11"'; expect "uuid version mismatch" 1
run 'uuid = "1.10"' 'uuid = "1.11"' '# dep-sync-allow: uuid test'; expect "allow line" 0
run 'uuid = "1.10"' 'uuid = "1.11"' '  # dep-sync-allow: uuid indented'; expect "indented allow line" 0
run 'uuid = "1.10"' 'uuid = "1.11"' '#   # dep-sync-allow: uuid doc example'; expect "doc example is not an allow" 1
run 'x = { path = 5 }' 'x = { path = 5 }'; expect "unsupported path form fails closed" 1
run 'x = { git = 7 }' 'x = { git = 7 }'; expect "non-string git fails closed" 1
run 'x = { version = "1", registry-index = "https://a.example/index" }' 'x = { version = "1", registry-index = "https://b.example/index" }'; expect "registry-index mismatch" 1
run 'x = { version = "1", registry-index = "https://a.example/index" }' 'x = { version = "1", registry-index = "https://a.example/index" }'; expect "registry-index match is unsupported" 1
run 'x = { path = "crates/shim", base = "a" }' 'x = { path = "crates/shim", base = "b" }'; expect "base mismatch" 1
run 'x = { path = "crates/shim", base = "a" }' 'x = { path = "crates/shim", base = "a" }'; expect "base match is unsupported" 1
run 'x = { version = "1", frobnicate = 1 }' 'x = { version = "1", frobnicate = 2 }'; expect "unknown key mismatch" 1
run 'x = { version = "1", frobnicate = 1 }' 'x = { version = "1", frobnicate = 1 }'; expect "unknown key match is unsupported" 1
run 'x = { version = "1" }' 'x = { version = "1", frobnicate = 1 }'; expect "unknown key on one side only" 1
run 'x = { version = "1", package = 5 }' 'x = { version = "1", package = 5 }'; expect "non-string package fails closed" 1
run 'x = { version = "1", optional = true, default_features = false }' 'x = { version = "1", optional = true, default_features = false }'; expect "recognized optional and default_features" 0
printf '[workspace]\ndependencies = 5\n' > "$tmp/Cargo.toml"; printf '[workspace.dependencies]\nx = "1"\n' > "$tmp/apps/native/Cargo.toml"
out=$(DEP_SKEW_SYNC_ONLY=1 DEP_SKEW_ROOT_MANIFEST="$tmp/Cargo.toml" DEP_SKEW_NATIVE_MANIFEST="$tmp/apps/native/Cargo.toml" bash "$script" 2>&1); code=$?
expect "non-table dependencies fails closed" 1
if printf '%s\n' "$out" | grep -q Traceback; then failed=$((failed + 1)); echo "FAIL traceback in output"; else pass=$((pass + 1)); echo "ok   no traceback"; fi

# Missing interpreter / tomllib: fail closed.
mkdir -p "$tmp/nopy"
for tool in bash dirname cat; do ln -s "$(command -v $tool)" "$tmp/nopy/$tool"; done
printf '[workspace.dependencies]\nx = "1"\n' > "$tmp/Cargo.toml"; cp "$tmp/Cargo.toml" "$tmp/apps/native/Cargo.toml"
out=$(PATH="$tmp/nopy" DEP_SKEW_SYNC_ONLY=1 DEP_SKEW_ROOT_MANIFEST="$tmp/Cargo.toml" \
  DEP_SKEW_NATIVE_MANIFEST="$tmp/apps/native/Cargo.toml" "$tmp/nopy/bash" "$script" 2>&1); code=$?
expect "python3 missing" 1
mkdir -p "$tmp/notoml"
printf '#!/bin/sh\necho "ModuleNotFoundError: No module named tomllib" >&2\nexit 1\n' > "$tmp/notoml/python3"
chmod +x "$tmp/notoml/python3"
out=$(PATH="$tmp/notoml:$PATH" DEP_SKEW_SYNC_ONLY=1 DEP_SKEW_ROOT_MANIFEST="$tmp/Cargo.toml" \
  DEP_SKEW_NATIVE_MANIFEST="$tmp/apps/native/Cargo.toml" bash "$script" 2>&1); code=$?
expect "tomllib missing" 1

# Sync and wire skew both failing: stub cargo reports uuid 1.10 for the root
# workspace and 1.11 for apps/native.
mkdir -p "$tmp/stub"
cat > "$tmp/stub/cargo" <<'STUB'
#!/bin/sh
case "$PWD" in */apps/native) v=1.11.0 ;; *) v=1.10.0 ;; esac
cat <<JSON
{"packages":[{"id":"c","name":"sd-client","version":"0.1.0"},{"id":"t","name":"sd-core-types","version":"0.1.0"},{"id":"u","name":"uuid","version":"$v"}],
"resolve":{"nodes":[{"id":"c","deps":[{"pkg":"u","dep_kinds":[{"kind":null}]}]},{"id":"t","deps":[]},{"id":"u","deps":[]}]}}
JSON
STUB
chmod +x "$tmp/stub/cargo"
printf '[workspace.dependencies]\nanyhow = "1"\n' > "$tmp/Cargo.toml"
printf '[workspace.dependencies]\nanyhow = { package = "anyhow2", version = "1" }\n' > "$tmp/apps/native/Cargo.toml"
out=$(PATH="$tmp/stub:$PATH" DEP_SKEW_ROOT_MANIFEST="$tmp/Cargo.toml" \
  DEP_SKEW_NATIVE_MANIFEST="$tmp/apps/native/Cargo.toml" bash "$script" 2>&1); code=$?
expect "sync and wire skew together" 1
for want in "sync   anyhow" "wire   uuid" "wire-encoding skew: 1"; do
  if printf '%s\n' "$out" | grep -q "$want"; then pass=$((pass + 1)); echo "ok   reported: $want"
  else failed=$((failed + 1)); echo "FAIL missing report: $want"; echo "$out"; fi
done

echo
echo "dep-skew-test: $pass passed, $failed failed"
[ "$failed" -eq 0 ]
