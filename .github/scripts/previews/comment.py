#!/usr/bin/env python3
"""Renders the sticky "Previews" comment from diff.py's report.json.

With --base-url the tables embed images from that URL (the previews branch).
Without it, which is the case for fork pull requests, the output lists scene
names only and says why there are no images.
"""
import argparse
import json
from pathlib import Path

MARKER = "<!-- sd-previews -->"


def label(name):
    scene, _, theme = name.removesuffix(".png").rpartition("__")
    return f"{scene} ({theme})"


def img(base_url, side, name, width):
    return f'<img src="{base_url}/{side}/{name}" width="{width}" alt="{label(name)}">'


def build(report, base_url, head_sha, baseline, run_url, stub=False):
    changed, new, removed, unchanged = (report[k] for k in ("changed", "new", "removed", "unchanged"))
    lines = [MARKER, "## Previews", ""]
    counts = f"{len(changed)} changed, {len(new)} new, {len(removed)} removed, {len(unchanged)} unchanged"
    lines.append(f"Scenes rendered at `{head_sha[:9]}` against the merge base: {counts}.")
    if stub:
        lines += ["", "> These are placeholder images from the stub renderer, not the app."]
    if not baseline:
        lines += ["", "The merge base could not render previews, so every scene shows as new."]
    if base_url is None:
        lines += [
            "",
            "Images are not embedded because they were not published: a fork or bot token cannot write, or the pull request is closed. "
            f"Download the `previews` artifact from [the run]({run_url}).",
        ]
        for title, items in (("Changed", changed), ("New", new), ("Removed", removed)):
            if items:
                lines += ["", f"**{title}:** " + ", ".join(label(i["name"]) for i in items)]
        return "\n".join(lines) + "\n"

    if changed:
        lines += ["", "### Changed", "", "| Scene | Before | After |", "| --- | --- | --- |"]
        for item in changed:
            name = item["name"]
            detail = "size changed" if item["pixels"] is None else f"{item['percent']}% of pixels"
            lines.append(
                f"| {label(name)}<br>{detail} | {img(base_url, 'before', name, 360)} | {img(base_url, 'after', name, 360)} |"
            )
    if new:
        lines += ["", "### New", ""]
        lines += [img(base_url, "after", i["name"], 240) for i in new]
    if removed:
        lines += ["", "### Removed", ""]
        lines += [img(base_url, "before", i["name"], 240) for i in removed]
    if unchanged:
        lines += ["", f"<details><summary>Unchanged ({len(unchanged)})</summary>", ""]
        lines += [img(base_url, "after", i["name"], 160) for i in unchanged]
        lines += ["", "</details>"]
    if not (changed or new or removed):
        lines += ["", "No scene changed."]
    lines += ["", f"<sub>A scene counts as changed when more than {report['min_pixels']} pixels differ by more than {report['fuzz_percent']:g}%.</sub>"]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--base-url")
    parser.add_argument("--head-sha", required=True)
    parser.add_argument("--no-baseline", action="store_true")
    parser.add_argument("--stub", action="store_true")
    parser.add_argument("--run-url", default="")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    report = json.loads(args.report.read_text())
    args.out.write_text(build(report, args.base_url, args.head_sha, not args.no_baseline, args.run_url, args.stub))


if __name__ == "__main__":
    main()
