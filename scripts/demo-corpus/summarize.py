#!/usr/bin/env python3
"""Count a corpus tree, or the thumbnails a snapshot holds, as JSON.

    summarize.py <corpus-dir>
    summarize.py thumbs <instance-dir>
"""
import collections
import glob
import hashlib
import json
import os
import sqlite3
import sys
import time

KINDS = {
    "photo": {".jpg", ".jpeg", ".heic", ".heif"},
    "image": {".png", ".svg", ".gif", ".webp"},
    "video": {".mp4", ".mov", ".webm", ".ogv", ".mkv"},
    "audio": {".ogg", ".oga", ".mp3", ".flac", ".wav"},
    "pdf": {".pdf"},
    "document": {".docx", ".md", ".txt"},
    "archive": {".zip"},
}


def kind_of(rel, name):
    if rel.startswith("Code/"):
        return "code"
    ext = os.path.splitext(name)[1].lower()
    for kind, exts in KINDS.items():
        if ext in exts:
            return kind
    return "other"


def longest_name(root):
    longest = 0
    for _, dirnames, filenames in os.walk(root):
        for name in dirnames + filenames:
            longest = max(longest, len(name.encode()))
    return longest


def corpus(root):
    kinds = collections.Counter()
    sizes = collections.Counter()
    digests = collections.defaultdict(list)
    files = dirs = symlinks = hidden = total = empty_dirs = empty_files = 0
    oldest = newest = None
    largest = ("", 0)
    for dirpath, dirnames, filenames in os.walk(root):
        entries = len(dirnames) + len(filenames)
        if entries == 0:
            empty_dirs += 1
        if entries > largest[1]:
            largest = (os.path.relpath(dirpath, root), entries)
        dirs += len([d for d in dirnames if not os.path.islink(os.path.join(dirpath, d))])
        symlinks += len([d for d in dirnames if os.path.islink(os.path.join(dirpath, d))])
        for name in filenames:
            full = os.path.join(dirpath, name)
            rel = os.path.relpath(full, root)
            if os.path.islink(full):
                symlinks += 1
                continue
            files += 1
            size = os.path.getsize(full)
            empty_files += size == 0
            stamp = int(os.path.getmtime(full))
            oldest = stamp if oldest is None else min(oldest, stamp)
            newest = stamp if newest is None else max(newest, stamp)
            total += size
            hidden += name.startswith(".")
            kind = kind_of(rel, name)
            kinds[kind] += 1
            sizes[kind] += size
            if size and not rel.startswith("Code/"):
                h = hashlib.sha256()
                with open(full, "rb") as f:
                    for chunk in iter(lambda: f.read(1 << 20), b""):
                        h.update(chunk)
                digests[h.hexdigest()].append(rel)
    groups = [v for v in digests.values() if len(v) > 1]
    print(json.dumps({
        "files": files,
        "directories": dirs,
        "symlinks": symlinks,
        "hidden_files": hidden,
        "empty_directories": empty_dirs,
        "empty_files": empty_files,
        "largest_directory": {"path": largest[0], "entries": largest[1]},
        "longest_name_bytes": longest_name(root),
        "oldest_mtime": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(oldest)),
        "newest_mtime": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(newest)),
        "bytes": total,
        "by_kind": {k: {"files": kinds[k], "bytes": sizes[k]} for k in sorted(kinds)},
        "duplicate_groups": len(groups),
        "duplicate_extra_copies": sum(len(g) - 1 for g in groups),
    }, indent=2))


def thumbs(instance_dir):
    by_kind = collections.defaultdict(lambda: {"records": 0, "with_thumbnail": 0})
    for store in glob.glob(os.path.join(instance_dir, "sources", "*", "data.db")):
        con = sqlite3.connect("file:" + store + "?mode=ro", uri=True)
        sidecars = os.path.join(os.path.dirname(store), "sidecars.db")
        tiles = set()
        if os.path.exists(sidecars):
            side = sqlite3.connect("file:" + sidecars + "?mode=ro", uri=True)
            tiles = {bytes(r[0]) for r in side.execute("select uuid from tile")}
            side.close()
        query = "select r.uuid, f.extension from record r join facet_file f on f.record_uuid = r.uuid where r.type = 'file'"
        for uuid_, ext in con.execute(query):
            kind = kind_of("", "x." + (ext or ""))
            by_kind[kind]["records"] += 1
            by_kind[kind]["with_thumbnail"] += bytes(uuid_) in tiles
        con.close()
    print(json.dumps(dict(sorted(by_kind.items())), indent=2))


if __name__ == "__main__":
    if sys.argv[1] == "thumbs":
        thumbs(sys.argv[2])
    else:
        corpus(sys.argv[1])
