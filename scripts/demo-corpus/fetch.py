#!/usr/bin/env python3
"""Build the demo corpus: a believable home folder of public-domain and CC0 files.

Downloads every file in manifest.tsv, verifies its sha256, places it, clones
the pinned code repository, generates the documents derived from public-domain
text, adds duplicates, hidden files, symlinks and awkward names, then sets
every modification time from fixed rules so two runs give identical trees.

    python3 fetch.py --dest /tmp/demo-home --cache /tmp/demo-cache

Only the standard library is used. HEIC images need heif-enc (libheif-examples)
and are skipped with a warning when it is missing, unless --require-heic.
"""
import argparse
import concurrent.futures as cf
import hashlib
import os
import random
import re
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
UA = "SpacedriveDemoCorpus/1.0 (https://github.com/spacedriveapp/spacedrive; demo-corpus fetch script)"

REPO_URL = "https://github.com/sqlite/sqlite"
REPO_TAG = "version-3.54.1"
REPO_COMMIT = "57520227c95396ce39ba6ecaac8d475b78dd3964"
REPO_DEST = "Code/sqlite"

MTIME_START = 1672531200  # 2023-01-01T00:00:00Z
MTIME_SPAN = 3 * 365 * 86400 + 300 * 86400
HEIC_COUNT = 30


def log(*args):
    print(*args, file=sys.stderr, flush=True)


def read_manifest():
    rows = []
    with open(os.path.join(HERE, "manifest.tsv"), encoding="utf-8") as f:
        for line in f:
            if line.startswith("#") or not line.strip():
                continue
            kind, dest, sha, size, url, lic, author, mtime, title = line.rstrip("\n").split("\t")
            rows.append(dict(kind=kind, dest=dest, sha=sha, size=int(size), url=url,
                             license=lic, author=author, mtime=int(mtime) if mtime else None, title=title))
    return rows


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def download(row, cache):
    path = os.path.join(cache, row["sha"])
    if os.path.exists(path) and sha256_file(path) == row["sha"]:
        return path
    last = None
    for attempt in range(10):
        try:
            req = urllib.request.Request(row["url"], headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=180) as resp, open(path + ".part", "wb") as out:
                shutil.copyfileobj(resp, out)
            got = sha256_file(path + ".part")
            if got != row["sha"]:
                os.remove(path + ".part")
                raise SystemExit(f"sha256 mismatch for {row['url']}: manifest {row['sha']}, got {got}")
            os.replace(path + ".part", path)
            return path
        except SystemExit:
            raise
        except urllib.error.HTTPError as exc:
            last = exc
            if exc.code not in (429, 500, 502, 503, 504):
                break
            wait = exc.headers.get("Retry-After")
            time.sleep(min(int(wait), 120) if wait and wait.isdigit() else 10 + attempt * 10)
        except Exception as exc:
            last = exc
            time.sleep(3 + attempt * 3)
    raise SystemExit(f"could not download {row['url']}: {last}")


def derived_mtime(key):
    digest = hashlib.sha256(key.encode()).digest()
    return MTIME_START + int.from_bytes(digest[:8], "big") % MTIME_SPAN


def put(dest_root, rel, data=None, src=None, mtime=None, mode=None):
    path = os.path.join(dest_root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if src is not None:
        shutil.copyfile(src, path)
    else:
        with open(path, "wb") as f:
            f.write(data)
    if mode is not None:
        os.chmod(path, mode)
    if mtime is not None:
        os.utime(path, (mtime, mtime))
    return path


def paragraphs(text):
    body = text
    start = re.search(r"\*\*\* START OF.*?\*\*\*", body)
    if start:
        body = body[start.end():]
    end = re.search(r"\*\*\* END OF", body)
    if end:
        body = body[:end.start()]
    paras = [re.sub(r"\s+", " ", p).strip() for p in re.split(r"\n\s*\n", body.replace("\r\n", "\n"))]
    return [p for p in paras if 120 <= len(p) <= 900 and not p.isupper()]


def docx_bytes(title, paras):
    def esc(s):
        return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    body = f'<w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>{esc(title)}</w:t></w:r></w:p>'
    for p in paras:
        body += f'<w:p><w:r><w:t xml:space="preserve">{esc(p)}</w:t></w:r></w:p>'
    parts = {
        "[Content_Types].xml": '<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>',
        "_rels/.rels": '<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>',
        "word/document.xml": f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>',
    }
    import io
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        for name, content in parts.items():
            info = zipfile.ZipInfo(name, date_time=(2024, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, content)
    return buf.getvalue()


def clone_repo(dest_root, cache):
    target = os.path.join(dest_root, REPO_DEST)
    cached = os.path.join(cache, "sqlite-" + REPO_COMMIT)
    if not os.path.isdir(cached):
        tmp = cached + ".part"
        shutil.rmtree(tmp, ignore_errors=True)
        subprocess.run(["git", "clone", "--quiet", "--depth", "1", "--branch", REPO_TAG, REPO_URL, tmp], check=True)
        head = subprocess.run(["git", "-C", tmp, "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
        if head != REPO_COMMIT:
            raise SystemExit(f"{REPO_URL} {REPO_TAG} is {head}, manifest pins {REPO_COMMIT}")
        os.replace(tmp, cached)
    shutil.copytree(cached, target, symlinks=True)
    stamp = int(subprocess.run(["git", "-C", target, "log", "-1", "--format=%ct"], check=True, capture_output=True, text=True).stdout)
    return target, stamp


def apply_mtimes(dest_root, fixed):
    """Files get the time the rules give them; each directory takes its newest child."""
    for dirpath, dirnames, filenames in os.walk(dest_root, topdown=False):
        newest = 0
        for name in filenames + [d for d in dirnames if os.path.islink(os.path.join(dirpath, d))]:
            full = os.path.join(dirpath, name)
            rel = os.path.relpath(full, dest_root)
            stamp = fixed.get(rel)
            if stamp is None:
                stamp = next((s for prefix, s in fixed.items() if prefix.endswith("/") and rel.startswith(prefix)), None)
            if stamp is None:
                stamp = derived_mtime(rel)
            os.utime(full, (stamp, stamp), follow_symlinks=False)
            newest = max(newest, stamp)
        for name in dirnames:
            full = os.path.join(dirpath, name)
            if not os.path.islink(full):
                newest = max(newest, int(os.stat(full).st_mtime))
        if not newest:
            newest = derived_mtime(os.path.relpath(dirpath, dest_root) + "/")
        os.utime(dirpath, (newest, newest))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dest", required=True, help="corpus root to create (must not exist)")
    ap.add_argument("--cache", required=True, help="download cache, reused between runs")
    ap.add_argument("--jobs", type=int, default=3)
    ap.add_argument("--require-heic", action="store_true")
    ap.add_argument("--no-repo", action="store_true", help="skip the git clone (tests)")
    args = ap.parse_args()
    dest = os.path.abspath(args.dest)
    if os.path.exists(dest):
        raise SystemExit(f"{dest} exists; fetch builds a fresh tree")
    os.makedirs(args.cache, exist_ok=True)
    rows = read_manifest()

    log(f"downloading {len(rows)} files")
    with cf.ThreadPoolExecutor(args.jobs) as pool:
        paths = list(pool.map(lambda r: download(r, args.cache), rows))

    fixed = {}
    by_kind = {}
    os.makedirs(dest)
    for row, path in zip(rows, paths):
        stamp = row["mtime"] or derived_mtime(row["dest"])
        put(dest, row["dest"], src=path, mtime=stamp)
        fixed[row["dest"]] = stamp
        by_kind.setdefault(row["kind"], []).append((row, path, stamp))

    photos = sorted(by_kind.get("photo", []) + by_kind.get("photo-gps", []), key=lambda t: t[0]["sha"])
    pdfs = sorted(by_kind.get("pdf", []), key=lambda t: t[0]["sha"])
    songs = sorted(by_kind.get("audio", []), key=lambda t: t[0]["sha"])
    videos = sorted(by_kind.get("video", []), key=lambda t: t[0]["sha"])
    books = sorted(by_kind.get("text", []), key=lambda t: t[0]["dest"])

    def add(rel, src, stamp):
        put(dest, rel, src=src, mtime=stamp)
        fixed[rel] = stamp

    def add_bytes(rel, data, stamp=None):
        stamp = stamp or derived_mtime(rel)
        put(dest, rel, data=data, mtime=stamp)
        fixed[rel] = stamp

    heic_made = 0
    if shutil.which("heif-enc"):
        gps = [t for t in photos if t[0]["kind"] == "photo-gps"][:HEIC_COUNT]
        tmpdir = os.path.join(args.cache, "heic-tmp")
        os.makedirs(tmpdir, exist_ok=True)
        for n, (row, path, stamp) in enumerate(gps):
            out = os.path.join(tmpdir, f"{n}.heic")
            jpg = os.path.join(tmpdir, f"{n}.jpg")
            shutil.copyfile(path, jpg)
            r = subprocess.run(["heif-enc", "-q", "75", jpg, "-o", out], capture_output=True)
            if r.returncode != 0:
                log("heif-enc failed for", row["dest"], r.stderr.decode()[-200:])
                continue
            add(f"Photos/iPhone/IMG_{4001 + n:04d}.HEIC", out, stamp)
            heic_made += 1
    if heic_made < HEIC_COUNT:
        msg = f"only {heic_made} HEIC images made (heif-enc {'missing' if not shutil.which('heif-enc') else 'failed'})"
        if args.require_heic:
            raise SystemExit(msg)
        log("warning:", msg)

    parsed_books = []
    for row, path, stamp in books:
        with open(path, encoding="utf-8", errors="replace") as f:
            paras = paragraphs(f.read())
        if len(paras) < 8:
            raise SystemExit(f"{row['dest']}: too few usable paragraphs")
        parsed_books.append((row["title"], row["author"].split(" via ")[0], paras))

    rng = random.Random(20261204)
    for title, author, paras in parsed_books:
        add_bytes(f"Documents/Notes/Reading notes - {title}.md",
                  (f"# {title}\n\n{author}\n\n## Passages worth keeping\n\n" +
                   "\n\n".join(f"> {p}" for p in rng.sample(paras, min(5, len(paras)))) + "\n\n## My thoughts\n\n- Come back to this one.\n- Lend it to someone.\n").encode())
        add_bytes(f"Documents/Work/Excerpts/{title} (excerpt).docx", docx_bytes(f"{title}, excerpt", rng.sample(paras, min(12, len(paras)))))

    journal_books = parsed_books
    for n in range(150):
        day = MTIME_START + n * 6 * 86400 + 3600 * 21
        stamp_date = time.strftime("%Y-%m-%d", time.gmtime(day))
        title, author, paras = journal_books[n % len(journal_books)]
        add_bytes(f"Documents/Journal/{stamp_date[:4]}/{stamp_date}.md",
                  (f"# {stamp_date}\n\nRead some of {title} tonight.\n\n> {rng.choice(paras)}\n\nNeed to sleep more.\n").encode(), day)

    deep = "Documents/Work/Projects/2025/Q3/Planning/Reports/Archive/Drafts/Final"
    add_bytes(f"{deep}/summary.txt", ("\n\n".join(rng.sample(parsed_books[0][2], 3))).encode())
    long_name = "Notes from the very long meeting about the quarterly planning of everything that could possibly be planned " + "and then some more words so the name gets really long " * 2 + ".txt"
    add_bytes(f"Documents/Archive/{long_name[:200]}", ("\n\n".join(rng.sample(parsed_books[1][2], 4))).encode())
    unicode_names = [
        "Documents/Notes/Ünïcödé Notes — 日本語 メモ 📝.md",
        "Documents/Notes/Café menu (déjà vu).txt",
        "Documents/Notes/Заметки по проекту.txt",
        "Documents/Notes/수업 필기 2025.md",
        "Documents/Notes/ملاحظات.txt",
        "Documents/Notes/Ελληνικά σημειώσεις.md",
        "Photos/Trip to Zürich — Björn’s 40th/README.txt",
    ]
    for rel in unicode_names:
        add_bytes(rel, ("\n\n".join(rng.sample(parsed_books[2][2], 2)) + "\n").encode())

    pick_photos = photos[:25]
    for n, (row, path, stamp) in enumerate(pick_photos):
        name = os.path.basename(row["dest"])
        stem, dot, ext = name.rpartition(".")
        add(f"Downloads/{stem} ({n % 3 + 1}).{ext}", path, stamp + 86400)
    for n, (row, path, stamp) in enumerate(pdfs[:8]):
        add(f"Desktop/{os.path.basename(row['dest'])}", path, stamp + 3600)
    for n, (row, path, stamp) in enumerate(songs[:3]):
        add(f"Downloads/{os.path.splitext(os.path.basename(row['dest']))[0]} copy{os.path.splitext(row['dest'])[1]}", path, stamp)
    free_videos = [t for t in videos if not t[0]["license"].startswith("CC-BY")]
    if free_videos:
        row, path, stamp = free_videos[0]
        add(f"Desktop/{os.path.splitext(os.path.basename(row['dest']))[0]} copy{os.path.splitext(row['dest'])[1]}", path, stamp)
    for n, (row, path, stamp) in enumerate(photos[25:55]):
        add(f"Photos/Screenshots/IMG_{7001 + n:04d}.JPG", path, stamp)

    zip_path = os.path.join(dest, "Downloads", "old-docs-backup.zip")
    with zipfile.ZipFile(zip_path, "w") as z:
        for row, path, stamp in pdfs[10:16]:
            info = zipfile.ZipInfo(os.path.basename(row["dest"]), date_time=(2024, 3, 9, 12, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            with open(path, "rb") as f:
                z.writestr(info, f.read())
    fixed["Downloads/old-docs-backup.zip"] = derived_mtime("zip")
    if free_videos:
        with open(free_videos[0][1], "rb") as f:
            add_bytes("Downloads/Unconfirmed 481726.crdownload", f.read(1 << 20))

    with open(os.path.join(HERE, "ATTRIBUTION.md"), "rb") as f:
        add_bytes("Videos/Blender/ATTRIBUTION.txt", f.read())
    add_bytes("Downloads/notes.txt", b"remember to delete this folder\n")
    filler = bytes((i * 7 + 3) % 256 for i in range(6148))
    for rel in ("Desktop/.DS_Store", "Documents/.DS_Store", "Photos/.DS_Store", "Downloads/.DS_Store"):
        add_bytes(rel, filler)
    add_bytes("Documents/.hidden-notes.txt", b"not for the sidebar\n")
    add_bytes("Documents/Work/.~lock.Reading notes.docx#", b"alex,demo,localhost,04.12.2026 09:00;\n")
    add_bytes("Desktop/.localized", b"")

    if not args.no_repo:
        target, stamp = clone_repo(dest, args.cache)
        fixed[REPO_DEST + "/"] = stamp
    os.makedirs(os.path.join(dest, "Desktop"), exist_ok=True)
    links = {
        "Desktop/sqlite": "../Code/sqlite",
        "Documents/Pictures": "../Photos",
        "Photos/Latest": "2024",
    }
    for rel, target_rel in links.items():
        link = os.path.join(dest, rel)
        os.makedirs(os.path.dirname(link), exist_ok=True)
        os.symlink(target_rel, link)
        fixed[rel] = derived_mtime(rel)

    for rel in ("Documents/Empty Folder", "Downloads/Untitled Folder", "Desktop/New Folder", "Music/Playlists"):
        os.makedirs(os.path.join(dest, rel), exist_ok=True)
    add_bytes("Documents/Empty file.txt", b"")

    apply_mtimes(dest, fixed)
    count = sum(len(f) for _, _, f in os.walk(dest))
    log(f"built {dest}: {count} files, {heic_made} HEIC")


if __name__ == "__main__":
    main()
