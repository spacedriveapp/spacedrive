#!/usr/bin/env python3
"""Check an opened copy of the frozen demo library against its fixed content.

The public `demo-library` release is frozen at store schema 8. What it must
show is written down once, in expectation-schema8.json beside this file, and
never derived from the release's own manifest.json. A freshly built snapshot
has new record ids, so this expectation does not apply to it (check.sh checks
those).

    expect.py content --cli <sd-cli> --data-dir <dir> --instance <name> --corpus <dir>
    expect.py schema --instance-dir <data-dir>/instances/<name>
    expect.py assets <dir holding the three release assets>

`content` needs a running daemon whose source was relocated to <corpus>. It
waits up to 60 seconds for the daemon to answer and the source to be attached
and idle there, asking for nothing else, and then judges the first answer to
each request. Nothing is retried: a folder that lists empty or wrong first
fails even if it would fill in later.

In expectation-schema8.json each folder maps a name to
[record id, type, size] and, for a folder inside it, a fourth value: its
recursive byte total. A listing reports a folder's own size (the third value)
while it answers from the store, and the total once it answers from the index,
so either of the two is right and nothing else is.
"""

import argparse
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
EXPECTATION = HERE / "expectation-schema8.json"
MIGRATE_RS = HERE.parent.parent / "crates" / "store" / "src" / "migrate.rs"
READY_SECONDS = 60
# How many differences of one folder are spelled out before the rest are counted.
SHOWN = 5


def load_expectation():
    with open(EXPECTATION, encoding="utf-8") as file:
        return json.load(file)


class CliError(Exception):
    pass


class Cli:
    def __init__(self, cli, data_dir, instance):
        self.base = [cli, "--data-dir", data_dir, "--instance", instance, "--format", "json"]

    def __call__(self, *args):
        try:
            result = subprocess.run(
                self.base + list(args), capture_output=True, encoding="utf-8", timeout=60
            )
        except subprocess.TimeoutExpired:
            raise CliError("no answer in 60s")
        if result.returncode != 0:
            raise CliError(result.stderr.strip() or f"sd-cli exited {result.returncode}")
        try:
            return json.loads(result.stdout)
        except ValueError:
            raise CliError(f"not JSON: {result.stdout[:200]!r}")


def same_folder(left, right):
    try:
        return os.path.samefile(left, right)
    except (OSError, TypeError):
        return False


def wait_ready(sd, corpus, seconds=READY_SECONDS):
    """Wait for the daemon and the relocated source. Reads no folder."""
    deadline = time.monotonic() + seconds
    while True:
        try:
            sd("status")
            sources = sd("sources", "list")
            for source in sources:
                if (
                    source.get("attached") is True
                    and source.get("status") == "idle"
                    and same_folder(source.get("root"), corpus)
                ):
                    return None
            seen = [{k: s.get(k) for k in ("name", "root", "attached", "status")} for s in sources]
            last = f"sources: {seen}"
        except CliError as error:
            last = str(error)
        if time.monotonic() >= deadline:
            return (
                f"the daemon did not show a source attached and idle at {corpus} "
                f"within {seconds}s; last: {last}"
            )
        time.sleep(0.5)


def entry_name(row):
    """The name on disk. `name` drops the extension, and `extension` is
    lowercased, so neither says it exactly."""
    return os.path.basename(row["sd_path"]["Physical"]["path"])


def listing_differences(folder, want, listing):
    rows = listing.get("files", [])
    if not rows:
        return [f"{folder}: first listing is empty, expected {len(want)} entries"]
    got = {entry_name(row): row for row in rows}
    out = []
    if len(got) != len(rows):
        out.append("a name is listed twice")
    if listing.get("total_count") != len(want) or listing.get("has_more"):
        out.append(f"total_count {listing.get('total_count')}, expected {len(want)}")
    missing = sorted(set(want) - set(got))
    extra = sorted(set(got) - set(want))
    if missing:
        out.append(f"{len(missing)} missing, such as {missing[:3]}")
    if extra:
        out.append(f"{len(extra)} unexpected, such as {extra[:3]}")
    for name in sorted(set(want) & set(got)):
        record, kind, *sizes = want[name]
        row = got[name]
        if row.get("id") != record:
            out.append(f"{name}: record id {row.get('id')}, expected {record}")
        if str(row.get("kind", "")).lower() != kind:
            out.append(f"{name}: type {row.get('kind')}, expected {kind}")
        if row.get("size") not in sizes:
            allowed = " or ".join(str(size) for size in sizes)
            out.append(f"{name}: size {row.get('size')}, expected {allowed}")
    if len(out) > SHOWN:
        out = out[:SHOWN] + [f"and {len(out) - SHOWN} more differences"]
    return [f"{folder}: {line}" for line in out]


def content_differences(sd, corpus, expectation):
    """Every way the opened library differs from the expectation."""
    out = []
    folders = expectation["folders"]
    # Deepest first, so no listing of a parent comes before its child's.
    for folder in sorted(folders, key=lambda name: (-name.count("/"), name)):
        try:
            listing = sd("file", "list", os.path.join(corpus, folder))
        except CliError as error:
            out.append(f"{folder}: listing failed: {error}")
            continue
        out.extend(listing_differences(folder, folders[folder], listing))

    search = expectation["search"]
    try:
        found = sd("search", "files", search["query"])
        if found.get("total_found") != search["total"] or not found.get("total_is_exact"):
            out.append(
                f"search {search['query']!r}: {found.get('total_found')} results "
                f"(exact: {found.get('total_is_exact')}), expected {search['total']}"
            )
    except CliError as error:
        out.append(f"search {search['query']!r} failed: {error}")

    photo = expectation["thumbnail"]
    try:
        sidecars = sd("file", "sidecars", os.path.join(corpus, photo)) or {}
        if not any(
            s.get("kind") == "thumb" and s.get("variant") == "tile" and s.get("format") == "webp"
            for s in sidecars.get("sidecars", [])
        ):
            out.append(f"thumbnail missing for {photo}")
    except CliError as error:
        out.append(f"thumbnail of {photo}: {error}")
    return out


def build_schema_version():
    found = re.search(
        r"^pub const SCHEMA_VERSION: i64 = (\d+);",
        MIGRATE_RS.read_text(encoding="utf-8"),
        re.MULTILINE,
    )
    if not found:
        sys.exit(f"no SCHEMA_VERSION in {MIGRATE_RS}")
    return int(found.group(1))


def sqlite_value(path, sql, options):
    connection = sqlite3.connect(f"{path.resolve().as_uri()}?{options}", uri=True)
    try:
        return connection.execute(sql).fetchone()[0]
    finally:
        connection.close()


def schema_differences(instance_dir, build, frozen):
    """The stores reached the build's schema, and an upgrade left a backup."""
    stores = sorted(Path(instance_dir).glob("sources/*/data.db"))
    if not stores:
        return [f"no source store under {instance_dir}/sources"]
    out = []
    for store in stores:
        version = sqlite_value(store, "PRAGMA user_version", "mode=rw")
        if version != build:
            out.append(f"{store}: user_version {version}, expected the build's {build}")
        if build <= frozen:
            continue
        backup = store.with_name(f"data.pre-schema-{build}.db")
        if not backup.is_file():
            out.append(f"{backup}: no backup from before the upgrade")
            continue
        try:
            held = sqlite_value(backup, "PRAGMA user_version", "mode=ro&immutable=1")
            integrity = sqlite_value(backup, "PRAGMA integrity_check", "mode=ro&immutable=1")
        except sqlite3.Error as error:
            out.append(f"{backup}: does not open: {error}")
            continue
        if held != frozen:
            out.append(f"{backup}: user_version {held}, expected {frozen}")
        if integrity != "ok":
            out.append(f"{backup}: integrity_check says {integrity!r}")
    return out


def asset_differences(directory, assets):
    out = []
    for name, want in assets.items():
        path = Path(directory) / name
        if not path.is_file():
            out.append(f"{path}: missing")
            continue
        digest = hashlib.sha256()
        with open(path, "rb") as file:
            for block in iter(lambda: file.read(1 << 20), b""):
                digest.update(block)
        if digest.hexdigest() != want:
            out.append(f"{name}: sha256 {digest.hexdigest()}, pinned {want}")
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    content = commands.add_parser("content")
    content.add_argument("--cli", required=True)
    content.add_argument("--data-dir", required=True)
    content.add_argument("--instance", required=True)
    content.add_argument("--corpus", required=True)
    schema = commands.add_parser("schema")
    schema.add_argument("--instance-dir", required=True)
    assets = commands.add_parser("assets")
    assets.add_argument("directory")
    args = parser.parse_args()
    expectation = load_expectation()

    if args.command == "content":
        sd = Cli(args.cli, args.data_dir, args.instance)
        not_ready = wait_ready(sd, args.corpus)
        differences = (
            [not_ready] if not_ready else content_differences(sd, args.corpus, expectation)
        )
        passed = (
            f"content matches: {len(expectation['folders'])} folders, "
            f"search {expectation['search']['query']!r}, one thumbnail"
        )
    elif args.command == "schema":
        build = build_schema_version()
        differences = schema_differences(args.instance_dir, build, expectation["schema_version"])
        passed = f"store schema is the build's {build}"
    else:
        differences = asset_differences(args.directory, expectation["assets"])
        passed = "assets match the pinned digests"

    if differences:
        for line in differences:
            print(f"::error::frozen demo library: {line}", file=sys.stderr)
        sys.exit(1)
    print(passed)


if __name__ == "__main__":
    main()
