#!/usr/bin/env bash
# Lists every package in the dependency closure of sd-client or sd-core-types
# that resolves to different versions in the root workspace and in
# apps/native. Both workspaces build those two crates, each from its own
# Cargo.lock, so the app can ship versions that core/tests/native_wire_test.rs
# never ran against.
#
# It also compares the two [workspace.dependencies] tables (see sync_check).
#
# Crates that affect wire encoding (WIRE below) must match: the script exits 1
# if any differ. Everything else is reported only. Needs cargo and jq, and no
# build. Run from anywhere. Also needs python3 >= 3.11 (tomllib).

set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
ROOT1=${DEP_SKEW_ROOT1:-sd-client}
ROOT2=${DEP_SKEW_ROOT2:-sd-core-types}
WIRE='serde serde_core serde_derive serde_json uuid chrono rmp-serde bincode base64 hex url'

# "name version" lines for the closure of the two crates, dev-only edges
# excluded, one workspace at a time.
closure() {
	(cd "$1" && cargo metadata --locked --format-version 1) | jq -r --arg r1 "$ROOT1" --arg r2 "$ROOT2" '
		. as $m
		| ([$m.packages[] | select(.name == $r1 or .name == $r2) | .id]) as $roots
| if ($roots | length) != 2 then error("expected \($r1) and \($r2) in this workspace, found \($roots | length) of 2") else . end
		| ($m.resolve.nodes | map({key: .id, value: [.deps[] | select(any(.dep_kinds[]; .kind != "dev")) | .pkg]}) | from_entries) as $edges
		| {seen: {}, todo: $roots}
		| until(.todo | length == 0;
			.todo[0] as $id
			| if .seen[$id] then .todo |= .[1:]
			  else .seen[$id] = true | .todo = (.todo[1:] + ($edges[$id] // [])) end)
		| .seen | keys[] as $id
		| $m.packages[] | select(.id == $id) | "\(.name) \(.version)"' | sort -u
}

# apps/native/Cargo.toml copies shared entries from the root Cargo.toml by
# hand. Every name in both [workspace.dependencies] tables must agree on the
# version requirement, features, default-features and source identity (package,
# git, rev, branch, tag, registry, and the resolved target of path), unless
# apps/native/Cargo.toml carries a line `# dep-sync-allow: <name> <reason>`.
# Anything it cannot interpret, including any dependency key outside
# KNOWN_KEYS, is reported as a difference (fail closed).
# DEP_SKEW_ROOT_MANIFEST, DEP_SKEW_NATIVE_MANIFEST and DEP_SKEW_SYNC_ONLY=1 let
# dep-skew-test.sh run this check against scratch manifests.
sync_check() {
python3 -I - "${DEP_SKEW_ROOT_MANIFEST:-$root/Cargo.toml}" "${DEP_SKEW_NATIVE_MANIFEST:-$root/apps/native/Cargo.toml}" <<'PY'
import os, re, sys, tomllib

SOURCE_KEYS = ("git", "rev", "branch", "tag", "registry")
# Every dependency key this check understands. Any other key (registry-index,
# base, artifact, a typo) is reported instead of silently ignored.
KNOWN_KEYS = {
    "version", "features", "default-features", "default_features", "optional",
    "package", "path", "git", "rev", "branch", "tag", "registry", "workspace",
}
UNSUPPORTED = []

def load(path):
    with open(path, "rb") as f:
        ws = tomllib.load(f).get("workspace", {})
    if not isinstance(ws, dict) or not isinstance(ws.get("dependencies", {}), dict):
        UNSUPPORTED.append(f"workspace: unsupported [workspace] or dependencies form in {path}")
        return {}
    deps = ws.get("dependencies", {})
    base = os.path.dirname(os.path.abspath(path))
    out = {}
    for name, spec in deps.items():
        if isinstance(spec, str):
            spec = {"version": spec}
        if not isinstance(spec, dict):
            UNSUPPORTED.append(f"{name}: unsupported dependency form in {path}")
            continue
        for key in sorted(set(spec) - KNOWN_KEYS):
            UNSUPPORTED.append(f"{name}: unsupported dependency key '{key}' in {path}")
        if not isinstance(spec.get("package", ""), str):
            UNSUPPORTED.append(f"{name}: non-string package in {path}")
        src = []
        for key in SOURCE_KEYS:
            if key in spec:
                if not isinstance(spec[key], str):
                    UNSUPPORTED.append(f"{name}: non-string {key} in {path}")
                src.append((key, str(spec[key])))
        if "path" in spec:
            if isinstance(spec["path"], str):
                src.append(("path", os.path.normpath(os.path.join(base, spec["path"]))))
            else:
                UNSUPPORTED.append(f"{name}: non-string path in {path}")
        out[name] = (
            spec.get("version"),
            tuple(sorted(spec.get("features", []))),
            spec.get("default-features", spec.get("default_features", True)),
            str(spec.get("package", name)),
            tuple(src),
        )
    return out

root, native = load(sys.argv[1]), load(sys.argv[2])
allow = set(re.findall(r"^[ \t]*#[ \t]*dep-sync-allow:\s*(\S+)", open(sys.argv[2]).read(), re.M))
bad = 0
for msg in UNSUPPORTED:
    bad += 1
    print(f"sync   {msg}")
for name in sorted(set(root) & set(native)):
    if root[name] != native[name] and name not in allow:
        bad += 1
        print(f"sync   {name}: root {root[name]} native {native[name]}")
for name in sorted(allow - (set(root) & set(native))):
    print(f"note: dep-sync-allow {name} matches no shared dependency")
print(f"workspace.dependencies compared: {len(set(root) & set(native))} shared, {bad} differ")
if bad:
    print("error: workspace.dependencies differ; align apps/native/Cargo.toml with the root, or add '# dep-sync-allow: <name> <reason>' there", file=sys.stderr)
    sys.exit(1)
PY
}

fail=0
sync_check || fail=1
echo
if [ "${DEP_SKEW_SYNC_ONLY:-}" = 1 ]; then exit $fail; fi

a=$(closure "$root")
b=$(closure "$root/apps/native")

report=$(jq -rn --arg a "$a" --arg b "$b" --arg wire "$WIRE" '
	def vers($t): $t | split("\n") | map(select(length > 0) | split(" ")) | group_by(.[0])
		| map({key: .[0][0], value: (map(.[1]) | sort)}) | from_entries;
	vers($a) as $ra | vers($b) as $rb
	| ($wire | split(" ")) as $w
	| [($ra | keys[]), ($rb | keys[])] | unique[] as $n
	| select(($ra[$n] // []) != ($rb[$n] // []))
	| "\(if ($w | index($n)) then "wire" else "other" end)\t\($n)\t\(($ra[$n] // ["-"]) | join(","))\t\(($rb[$n] // ["-"]) | join(","))"')

printf '%-6s %-28s %-24s %s\n' KIND PACKAGE ROOT NATIVE
if [ -n "$report" ]; then
	printf '%s\n' "$report" | awk -F'\t' '{printf "%-6s %-28s %-24s %s\n", $1, $2, $3, $4}'
fi

wire=$(printf '%s\n' "$report" | grep -c '^wire' || true)
other=$(printf '%s\n' "$report" | grep -c '^other' || true)
echo
echo "wire-encoding skew: $wire, other skew: $other"
if [ "$wire" -gt 0 ]; then
	echo "error: wire-encoding crates must resolve to the same version in both workspaces" >&2
	fail=1
fi
exit $fail
