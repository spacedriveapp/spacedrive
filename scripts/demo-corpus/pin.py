#!/usr/bin/env python3
"""Maintainer tool: rebuild manifest.tsv from Wikimedia Commons.

Queries the Commons search API for CC0 and public-domain files, keeps the
ones that fit the corpus budget, downloads each original to compute its
sha256, and writes manifest.tsv. Run it only to refresh the pinned corpus;
CI and consumers run fetch.py, which trusts the manifest and verifies hashes.

    python3 pin.py --cache ~/.cache/demo-corpus-pin
"""
import argparse
import concurrent.futures as cf
import hashlib
import html
import json
import os
import re
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request

API = "https://commons.wikimedia.org/w/api.php"
UA = "SpacedriveDemoCorpus/1.0 (https://github.com/spacedriveapp/spacedrive; demo-corpus pin script)"
HERE = os.path.dirname(os.path.abspath(__file__))
OK_LICENSE = re.compile(r"^(CC0|Public domain|PD)", re.I)

PHOTO_WORDS = [
    "church", "mountain", "street", "flower", "bird", "bridge", "river", "city", "market",
    "beach", "forest", "castle", "train", "museum", "garden", "lake", "harbor", "sunset",
    "temple", "village", "tree", "boat", "building", "animal", "insect", "road", "winter",
    "autumn", "square", "tower", "island", "cat", "dog", "food", "car", "festival",
]
VIDEO_WORDS = ["nature", "city", "timelapse", "waves", "people", "street", "animal", "water", "bird", "traffic"]
MUSIC_WORDS = [
    "sonata", "piano", "symphony", "concerto", "prelude", "waltz", "nocturne", "jazz", "violin",
    "guitar", "quartet", "etude", "minuet", "fugue", "aria", "march", "folk", "blues",
]
PDF_WORDS = [
    "report", "manual", "guide", "paper", "catalog", "thesis", "annual", "handbook", "guidelines",
    "newsletter", "presentation", "minutes", "map", "plan", "study", "program", "brochure",
]
PNG_WORDS = ["screenshot", "diagram", "logo", "icon", "map", "chart", "poster", "illustration"]

BOOKS = [
    (1342, "Pride and Prejudice", "Jane Austen"), (84, "Frankenstein", "Mary Shelley"),
    (11, "Alice's Adventures in Wonderland", "Lewis Carroll"), (1661, "The Adventures of Sherlock Holmes", "Arthur Conan Doyle"),
    (2701, "Moby Dick", "Herman Melville"), (98, "A Tale of Two Cities", "Charles Dickens"),
    (1260, "Jane Eyre", "Charlotte Bronte"), (74, "The Adventures of Tom Sawyer", "Mark Twain"),
    (76, "Adventures of Huckleberry Finn", "Mark Twain"), (345, "Dracula", "Bram Stoker"),
    (1232, "The Prince", "Niccolo Machiavelli"), (174, "The Picture of Dorian Gray", "Oscar Wilde"),
    (205, "Walden", "Henry David Thoreau"), (1080, "A Modest Proposal", "Jonathan Swift"),
    (16328, "Beowulf", "Anonymous"), (46, "A Christmas Carol", "Charles Dickens"),
    (215, "The Call of the Wild", "Jack London"), (35, "The Time Machine", "H. G. Wells"),
    (36, "The War of the Worlds", "H. G. Wells"), (120, "Treasure Island", "Robert Louis Stevenson"),
    (1400, "Great Expectations", "Charles Dickens"), (219, "Heart of Darkness", "Joseph Conrad"),
    (1952, "The Yellow Wallpaper", "Charlotte Perkins Gilman"), (2554, "Crime and Punishment", "Fyodor Dostoyevsky"),
    (64317, "The Great Gatsby", "F. Scott Fitzgerald"), (158, "Emma", "Jane Austen"),
    (768, "Wuthering Heights", "Emily Bronte"), (1727, "The Odyssey", "Homer"),
]


def gutenberg_url(book_id):
    s = str(book_id)
    path = "/".join(s[:-1]) if len(s) > 1 else "0"
    return f"https://gutenberg.pglaf.org/{path}/{s}/{s}-0.txt"


STATIC = [
    ("video", "Videos/Blender/Big Buck Bunny - Trailer (400p).ogv",
     "https://upload.wikimedia.org/wikipedia/commons/b/b3/Big_Buck_Bunny_Trailer_400p.ogv",
     "CC-BY-3.0", "(c) copyright 2008, Blender Foundation / www.bigbuckbunny.org", "Big Buck Bunny trailer"),
    ("video", "Videos/Blender/Sintel - Trailer (1080p).ogv",
     "https://upload.wikimedia.org/wikipedia/commons/0/06/Sintel_trailer-1080p.ogv",
     "CC-BY-3.0", "(c) copyright Blender Foundation | durian.blender.org", "Sintel trailer"),
] + [
    ("text", f"Documents/Books/{title} - {author}.txt", gutenberg_url(i), "Public domain (USA)", f"{author} via Project Gutenberg", title)
    for i, title, author in BOOKS
]


def get(url, params=None, tries=10):
    if params:
        url += "?" + urllib.parse.urlencode(params)
    for attempt in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=120) as resp:
                return resp.read()
        except urllib.error.HTTPError as exc:
            if attempt == tries - 1 or exc.code not in (429, 500, 502, 503, 504):
                raise
            wait = exc.headers.get("Retry-After")
            time.sleep(min(int(wait), 120) if wait and wait.isdigit() else 10 + attempt * 10)
        except Exception as exc:
            if attempt == tries - 1:
                raise
            time.sleep(3 + attempt * 3)
            print("retry", url[:100], exc, file=sys.stderr)


def api(**params):
    params.update(action="query", format="json")
    return json.loads(get(API, params))


def search(query, limit, offset=0):
    data = api(list="search", srnamespace=6, srsearch=query, srlimit=limit, sroffset=offset)
    return [hit["title"] for hit in data["query"]["search"]]


def info(titles):
    out = {}
    for i in range(0, len(titles), 40):
        batch = titles[i:i + 40]
        data = api(
            titles="|".join(batch), prop="imageinfo",
            iiprop="url|size|mime|sha1|timestamp|extmetadata|metadata",
            iiextmetadatafilter="LicenseShortName|Artist|Copyrighted|DateTimeOriginal",
        )
        for page in data["query"]["pages"].values():
            ii = (page.get("imageinfo") or [None])[0]
            if ii:
                out[page["title"]] = ii
    return out


def plain(value):
    text = re.sub(r"<[^>]+>", "", value or "")
    text = html.unescape(text)
    return re.sub(r"\s+", " ", text).strip()[:120]


def duration(ii):
    ex = exif(ii)
    for key in ("playtime_seconds", "length", "duration"):
        try:
            if float(ex.get(key) or 0) > 0:
                return float(ex[key])
        except (TypeError, ValueError):
            pass
    return 0.0


def exif(ii):
    return {m["name"]: m["value"] for m in ii.get("metadata") or []}


def licensed(ii):
    meta = ii.get("extmetadata") or {}
    lic = plain((meta.get("LicenseShortName") or {}).get("value"))
    return lic if OK_LICENSE.match(lic) else None


def safe_name(title):
    name = title.split(":", 1)[1] if ":" in title else title
    name = unicodedata.normalize("NFC", name)
    name = re.sub(r'[\\/:*?"<>|\x00-\x1f]', "_", name).strip(" .")
    while len(name.encode()) > 200:
        stem, dot, ext = name.rpartition(".")
        name = stem[:-1] + dot + ext
    return name


def exif_time(ii):
    raw = exif(ii).get("DateTimeOriginal") or exif(ii).get("DateTime")
    if not raw:
        return None
    m = re.match(r"(\d{4}):(\d\d):(\d\d) (\d\d):(\d\d):(\d\d)", str(raw))
    if not m or m.group(1) < "1995":
        return None
    import calendar
    y, mo, d, h, mi, s = map(int, m.groups())
    if not (1 <= mo <= 12 and 1 <= d <= 31 and h < 24):
        return None
    return calendar.timegm((y, mo, d, h, mi, s))


def collect(words, per_word, query_tail, accept, want, depth=60):
    """Walk the search words round-robin so no single subject dominates."""
    picked, seen = {}, set()
    for word in words:
        if len(picked) >= want:
            break
        titles = [t for t in search(f"incategory:CC-Zero {query_tail} {word}", depth) if t not in seen]
        seen.update(titles)
        got = 0
        for title, ii in info(titles).items():
            if got >= per_word or len(picked) >= want:
                break
            lic = licensed(ii)
            if lic and accept(title, ii) and title not in picked:
                picked[title] = (ii, lic)
                got += 1
        print(f"  {word}: {len(picked)}/{want}", file=sys.stderr)
    return picked


def sha256_of(url, cache):
    key = hashlib.sha1(url.encode()).hexdigest()
    path = os.path.join(cache, key)
    if not os.path.exists(path):
        data = get(url)
        with open(path + ".part", "wb") as f:
            f.write(data)
        os.replace(path + ".part", path)
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest(), os.path.getsize(path)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cache", required=True)
    ap.add_argument("--photos", type=int, default=290)
    ap.add_argument("--reselect", action="store_true", help="search Commons again instead of reusing the cached selection")
    ap.add_argument("--out", default=os.path.join(HERE, "manifest.tsv"))
    args = ap.parse_args()
    os.makedirs(args.cache, exist_ok=True)
    rows = []
    selection = os.path.join(args.cache, "selection.json")
    if os.path.exists(selection) and not args.reselect:
        with open(selection) as f:
            rows = [tuple(r) for r in json.load(f)]
        print("reusing", selection, file=sys.stderr)
        return finish(rows, args)

    def jpeg_ok(title, ii):
        ex = exif(ii)
        return (
            ii["mime"] == "image/jpeg" and 150_000 <= ii["size"] <= 2_300_000
            and ii.get("width", 0) >= 1200 and exif_time(ii) and ex.get("Make")
        )

    print("photos", file=sys.stderr)
    photos = collect(PHOTO_WORDS, 12, "filetype:bitmap", jpeg_ok, args.photos)
    for title, (ii, lic) in photos.items():
        ts = exif_time(ii)
        gps = "GPSLatitude" in exif(ii)
        year = time.strftime("%Y", time.gmtime(ts))
        month = time.strftime("%m %B", time.gmtime(ts))
        dest = f"Photos/{year}/{month}/{safe_name(title)}"
        rows.append(("photo-gps" if gps else "photo", dest, ii, lic, ts, title))

    print("png", file=sys.stderr)
    pngs = collect(PNG_WORDS, 6, "filetype:bitmap",
                   lambda t, ii: ii["mime"] == "image/png" and ii["size"] <= 600_000, 28)
    for title, (ii, lic) in pngs.items():
        rows.append(("image", f"Downloads/{safe_name(title)}", ii, lic, None, title))

    print("svg", file=sys.stderr)
    svgs = collect(PNG_WORDS, 2, "filetype:drawing",
                   lambda t, ii: ii["mime"] == "image/svg+xml" and ii["size"] <= 150_000, 8)
    for title, (ii, lic) in svgs.items():
        rows.append(("image", f"Documents/Design/{safe_name(title)}", ii, lic, None, title))

    print("video", file=sys.stderr)
    vids = collect(VIDEO_WORDS, 1, "filetype:video",
                   lambda t, ii: t.lower().endswith((".webm", ".ogv")) and 2_000_000 <= ii["size"] <= 22_000_000
                   and duration(ii) >= 6, 6)
    for title, (ii, lic) in vids.items():
        rows.append(("video", f"Videos/Clips/{safe_name(title)}", ii, lic, None, title))

    print("music", file=sys.stderr)
    songs = collect(MUSIC_WORDS, 3, "filetype:audio",
                    lambda t, ii: t.lower().endswith((".ogg", ".oga", ".mp3", ".flac"))
                    and 1_500_000 <= ii["size"] <= 8_000_000 and duration(ii) >= 60, 40)
    for title, (ii, lic) in songs.items():
        rows.append(("audio", f"Music/{safe_name(title)}", ii, lic, None, title))

    print("pdf", file=sys.stderr)
    pdfs = collect(PDF_WORDS, 4, "filetype:office",
                   lambda t, ii: ii["mime"] == "application/pdf" and 80_000 <= ii["size"] <= 2_500_000, 50)
    for title, (ii, lic) in pdfs.items():
        rows.append(("pdf", f"Documents/PDFs/{safe_name(title)}", ii, lic, None, title))

    with open(selection, "w") as f:
        json.dump(rows, f)
    finish(rows, args)


def finish(rows, args):
    statics = list(STATIC)
    print("hashing", len(rows) + len(statics), "files", file=sys.stderr)
    def work(row):
        kind, dest, ii, lic, ts, title = row
        url = ii["url"].split("?")[0]
        digest, size = sha256_of(url, args.cache)
        meta = ii.get("extmetadata") or {}
        author = plain((meta.get("Artist") or {}).get("value")) or "unknown"
        return (kind, dest, digest, str(size), url, lic, author.replace("\t", " "), str(ts or ""), title)

    def work_static(row):
        kind, dest, url, lic, author, title = row
        digest, size = sha256_of(url, args.cache)
        return (kind, dest, digest, str(size), url, lic, author, "", title)

    with cf.ThreadPoolExecutor(2) as pool:
        out = list(pool.map(work, rows)) + list(pool.map(work_static, statics))

    out.sort(key=lambda r: r[1])
    with open(args.out, "w", encoding="utf-8", newline="\n") as f:
        f.write("# kind\tdest\tsha256\tbytes\turl\tlicense\tauthor\tmtime\tsource_title\n")
        for r in out:
            f.write("\t".join(r) + "\n")
    total = sum(int(r[3]) for r in out)
    print(f"{len(out)} files, {total/1e6:.0f} MB", file=sys.stderr)


if __name__ == "__main__":
    main()
