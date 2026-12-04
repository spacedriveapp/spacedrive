#!/usr/bin/env python3
"""Compares two directories of <scene>__<theme>.png files.

An image counts as changed when more than --min-pixels pixels differ by more
than --fuzz percent on any channel, or when the sizes differ. Antialiasing and
GPU noise stay under that bar, a changed glyph does not.

Writes report.json with changed, new, removed and unchanged lists, and stages
what a comment needs under <stage>:

  before/, after/   full-size images of changed, removed and new scenes
  sheet/            for each changed scene, the compare command's labelled
                    side-by-side sheet
  thumb/            small copies for the comment: unchanged, new and removed
                    scenes, and a reduced copy of each sheet as sheet__<name>
"""
import argparse
import json
import shutil
import subprocess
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


def thumbnail(source, target, box):
    image = Image.open(source)
    image.thumbnail(box)
    image.save(target, optimize=True)


def stage(report, before_dir, after_dir, stage_dir, compare):
    shutil.rmtree(stage_dir, ignore_errors=True)
    for sub in ("before", "after", "sheet", "thumb"):
        (stage_dir / sub).mkdir(parents=True)
    for key in ("changed", "removed"):
        for item in report[key]:
            shutil.copy2(before_dir / item["name"], stage_dir / "before" / item["name"])
            if key == "removed":
                thumbnail(before_dir / item["name"], stage_dir / "thumb" / item["name"], (480, 480))
    for key in ("changed", "new"):
        for item in report[key]:
            shutil.copy2(after_dir / item["name"], stage_dir / "after" / item["name"])
            if key == "new":
                thumbnail(after_dir / item["name"], stage_dir / "thumb" / item["name"], (480, 480))
    for item in report["unchanged"]:
        thumbnail(after_dir / item["name"], stage_dir / "thumb" / item["name"], (480, 480))
    for item in report["changed"]:
        name = item["name"]
        sheet = stage_dir / "sheet" / name
        made = compare is not None and subprocess.run(
            [compare, "compare", str(before_dir / name), str(after_dir / name), "--out", str(sheet)],
            stdout=subprocess.DEVNULL,
        ).returncode == 0
        item["sheet"] = made and sheet.exists()
        if item["sheet"]:
            thumbnail(sheet, stage_dir / "thumb" / f"sheet__{name}", (1400, 1400))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--stage", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--fuzz", type=float, default=2.0)
    parser.add_argument("--min-pixels", type=int, default=16)
    parser.add_argument("--compare", help="sd-native-preview binary that makes the side-by-side sheets")
    args = parser.parse_args()

    report = classify(args.before, args.after, args.fuzz, args.min_pixels)
    report["fuzz_percent"] = args.fuzz
    report["min_pixels"] = args.min_pixels
    stage(report, args.before, args.after, args.stage, args.compare)
    args.report.write_text(json.dumps(report, indent=2) + "\n")
    print({k: len(v) for k, v in report.items() if isinstance(v, list)})


if __name__ == "__main__":
    sys.exit(main())
