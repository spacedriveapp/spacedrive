#!/usr/bin/env python3
"""Point a demo library's source at a corpus folder on this machine.

Kept for daemons older than `sources.relocate`, which does this through the
daemon (`sd-cli sources relocate "Demo Home" <corpus>`). Use that instead.

The core anchors a source to a volume uuid plus a path inside that volume, and
a volume uuid belongs to the machine that built the snapshot. After unpacking
the tarball anywhere else, the source resolves to nothing. This script rewrites
the source into the core's own unanchored form (no volume, absolute root), moves
the thumbnail cache to the key that form uses, and drops the build machine's
volume row. It touches nothing else, and it is safe to run again.

Stop the daemon first. Stdlib only, so it runs on a stock Mac.

    python3 repoint.py --data-dir <unpacked>/data --corpus <unpacked>/corpus
"""
import argparse
import glob
import hashlib
import json
import os
import sqlite3
import sys
import uuid

VOLUME_INDEX_NAMESPACE = uuid.UUID(int=0x9F2C_4E77_1B3A_4D58_9C21_6F0E_7A84_BD39)


def instance_dir(data_dir, instance):
    nested = os.path.join(data_dir, "instances", instance)
    return nested if os.path.isdir(nested) else data_dir


def uuid5(namespace, name):
    """UUIDv5 over raw name bytes. uuid.uuid5 wants a str on older Pythons, and the core hashes bytes."""
    digest = hashlib.sha1(namespace.bytes + name).digest()[:16]
    return uuid.UUID(bytes=digest, version=5)


def volume_key_dir(volume_uuid_bytes, root):
    if volume_uuid_bytes is not None:
        return uuid5(VOLUME_INDEX_NAMESPACE, bytes(volume_uuid_bytes)).hex
    return uuid5(VOLUME_INDEX_NAMESPACE, root.encode()).hex


def daemon_spelling(path):
    """The path as the core spells it. On macOS the core spells a folder on the
    data volume from that volume's mount point, /System/Volumes/Data/Users/...,
    and matches a folder against a source root by that spelling, so a root
    written as /Users/... would never match a folder under it."""
    if sys.platform != "darwin":
        return path
    data = "/System/Volumes/Data"
    if path == data or path.startswith(data + "/"):
        return path
    # Only a folder on the data volume itself; one on another disk keeps
    # the spelling its own mount gives it.
    if not os.path.exists(data) or os.stat(path).st_dev != os.stat(data).st_dev:
        return path
    spelled = data + path
    if os.path.exists(spelled) and os.path.samefile(path, spelled):
        return spelled
    return path


def repoint(data_dir, instance, corpus):
    corpus = os.path.realpath(corpus)
    if not os.path.isdir(corpus):
        sys.exit(f"{corpus} is not a directory")
    corpus = daemon_spelling(corpus)
    inst = instance_dir(data_dir, instance)
    dbs = sorted(glob.glob(os.path.join(inst, "libraries", "*.sdlibrary", "library.db")))
    if not dbs:
        sys.exit(f"no library under {inst}")
    changed = 0
    for db in dbs:
        con = sqlite3.connect(db)
        rows = con.execute(
            "select id, uuid, root, volume_uuid from sources where data_type = 'filesystem'"
        ).fetchall()
        for row_id, source_uuid, root, volume_uuid in rows:
            if volume_uuid is None and root == corpus:
                print(f"{db}: source already points at {corpus}")
                continue
            old_key = volume_key_dir(volume_uuid, root or "")
            new_key = volume_key_dir(None, corpus)
            con.execute("update sources set root = ?, volume_uuid = NULL where id = ?", (corpus, row_id))
            if volume_uuid is not None:
                con.execute("delete from volumes where uuid = ?", (volume_uuid,))
            source_json = os.path.join(inst, "sources", uuid.UUID(bytes=bytes(source_uuid)).hex, "source.json")
            if os.path.exists(source_json):
                with open(source_json) as f:
                    desc = json.load(f)
                desc["volume_uuid"] = None
                desc["relative_root"] = corpus
                with open(source_json, "w") as f:
                    json.dump(desc, f, indent=2)
            old_dir = os.path.join(inst, "volumes", old_key)
            new_dir = os.path.join(inst, "volumes", new_key)
            if old_key != new_key and os.path.isdir(old_dir) and not os.path.exists(new_dir):
                os.rename(old_dir, new_dir)
            changed += 1
            print(f"{db}: source {root!r} -> {corpus}")
        con.commit()
        con.close()
    return changed


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--data-dir", required=True)
    ap.add_argument("--instance", default="demo")
    ap.add_argument("--corpus", required=True)
    args = ap.parse_args()
    repoint(args.data_dir, args.instance, args.corpus)


if __name__ == "__main__":
    main()
