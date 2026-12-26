#!/usr/bin/env python3
r"""Check the column count of every markdown table under docs/native/.

GFM splits a table row on every unescaped `|`, including ones inside code
spans (only `\|` is kept as a literal pipe). So this counts every unescaped
`|` as a cell break and compares each row with its table's header row.

Usage: python3 docs/native/check-tables.py [dir]   (default: docs/native)
Exit status is 1 when any row has the wrong column count.
"""
import re
import sys
from pathlib import Path

DELIM = re.compile(r"^\s*\|?\s*:?-{1,}:?\s*(\|\s*:?-{1,}:?\s*)*\|?\s*$")


def cells(line):
    s = line.strip()
    if s.startswith("|"):
        s = s[1:]
    # a trailing unescaped pipe closes the last cell
    if s.endswith("|") and not s.endswith("\\|"):
        s = s[:-1]
    return len(re.split(r"(?<!\\)\|", s))


def main():
    root = Path(sys.argv[1] if len(sys.argv) > 1 else "docs/native")
    tables = rows = bad = 0
    for path in sorted(root.rglob("*.md")):
        lines = path.read_text(encoding="utf-8").split("\n")
        in_fence = False
        i = 0
        while i < len(lines):
            line = lines[i]
            if line.lstrip().startswith("```"):
                in_fence = not in_fence
            if (not in_fence and line.lstrip().startswith("|")
                    and i + 1 < len(lines) and DELIM.match(lines[i + 1])
                    and "-" in lines[i + 1]):
                want = cells(line)
                tables += 1
                j = i
                while j < len(lines) and lines[j].lstrip().startswith("|"):
                    rows += 1
                    got = cells(lines[j])
                    if got != want:
                        bad += 1
                        print(f"{path}:{j + 1}: {got} cells, header has {want}: {lines[j][:110]}")
                    j += 1
                i = j
                continue
            i += 1
    print(f"tables={tables} rows={rows} bad_rows={bad}")
    return 1 if bad else 0


sys.exit(main())
