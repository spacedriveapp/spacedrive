#!/usr/bin/env python3
"""Writes dummy preview PNGs named <scene>__<theme>.png.

The colour comes from apps/native/.preview-stub when that file exists, so a
pull request can change what the stub renders. A line "extra" adds a second scene.
"""
import hashlib
import struct
import sys
import zlib
from pathlib import Path

WIDTH, HEIGHT = 320, 200


def png(rgb):
    row = b"\x00" + bytes(rgb) * WIDTH
    raw = row * HEIGHT

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def main():
    out = Path(sys.argv[1])
    marker = Path("apps/native/.preview-stub")
    salt = marker.read_text() if marker.exists() else ""
    scenes = ["stub_scene"] + (["stub_extra"] if "extra" in salt else [])
    for scene in scenes:
        for theme, base in (("dark", (30, 32, 40)), ("light", (236, 238, 244))):
            shift = hashlib.sha256(f"{scene}{theme}{salt}".encode()).digest()[0] if salt else 0
            rgb = tuple((channel + shift) % 256 if salt else channel for channel in base)
            (out / f"{scene}__{theme}.png").write_bytes(png(rgb))


main()
