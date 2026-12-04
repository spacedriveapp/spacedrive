#!/usr/bin/env python3
"""Compares two directories of <scene>__<theme>.png files.

An image counts as changed when more than --min-pixels pixels differ by more
than --fuzz percent on any channel, or when the sizes differ. Antialiasing and
GPU noise stay under that bar, a changed glyph does not.

Writes report.json with changed, new, removed and unchanged lists, and stages
the images a comment needs under <stage>/before and <stage>/after.
"""
import argparse
import json
import shutil
import sys
from pathlib import Path

from PIL import Image, ImageChops


def differing_pixels(before_path, after_path, fuzz_percent):
    before = Image.open(before_path).convert("RGBA")
    after = Image.open(after_path).convert("RGBA")
    if before.size != after.size:
        return None
    diff = ImageChops.difference(before, after)
    r, g, b, a = diff.split()
    worst = ImageChops.lighter(ImageChops.lighter(r, g), ImageChops.lighter(b, a))
    limit = round(255 * fuzz_percent / 100)
    mask = worst.point(lambda v: 255 if v > limit else 0)
    return mask.histogram()[255]


def classify(before_dir, after_dir, fuzz_percent, min_pixels):
    before = {p.name for p in before_dir.glob("*.png")}
    after = {p.name for p in after_dir.glob("*.png")}
    changed, unchanged = [], []
    for name in sorted(before & after):
        pixels = differing_pixels(before_dir / name, after_dir / name, fuzz_percent)
        if pixels is None or pixels > min_pixels:
            width, height = Image.open(after_dir / name).size
            share = None if pixels is None else round(100 * pixels / (width * height), 3)
            changed.append({"name": name, "pixels": pixels, "percent": share})
        else:
            unchanged.append({"name": name})
    return {
        "changed": changed,
        "new": [{"name": n} for n in sorted(after - before)],
        "removed": [{"name": n} for n in sorted(before - after)],
        "unchanged": unchanged,
    }


def stage(report, before_dir, after_dir, stage_dir):
    shutil.rmtree(stage_dir, ignore_errors=True)
    (stage_dir / "before").mkdir(parents=True)
    (stage_dir / "after").mkdir(parents=True)
    for key in ("changed", "removed"):
        for item in report[key]:
            shutil.copy2(before_dir / item["name"], stage_dir / "before" / item["name"])
    for key in ("changed", "new", "unchanged"):
        for item in report[key]:
            shutil.copy2(after_dir / item["name"], stage_dir / "after" / item["name"])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--stage", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--fuzz", type=float, default=2.0)
    parser.add_argument("--min-pixels", type=int, default=16)
    args = parser.parse_args()

    report = classify(args.before, args.after, args.fuzz, args.min_pixels)
    report["fuzz_percent"] = args.fuzz
    report["min_pixels"] = args.min_pixels
    stage(report, args.before, args.after, args.stage)
    args.report.write_text(json.dumps(report, indent=2) + "\n")
    print({k: len(v) for k, v in report.items() if isinstance(v, list)})


if __name__ == "__main__":
    sys.exit(main())
