#!/usr/bin/env python3
"""COR-1 bench client: measures files.directory_listing and thumbs.request
against an isolated sd-daemon over the RPC TCP port. Not shipped.

Usage: bench.py run --daemon target/release/sd-daemon [--sizes 100000,1000000]
The script generates the folders, starts a daemon on a private instance and
data dir, runs every measurement, prints a JSON report, then deletes it all.
"""
import argparse, json, os, resource, shutil, socket, statistics, subprocess
import sys, tempfile, threading, time, uuid

INSTANCE = "cor1bench"


def port_for(instance):
    return 6970 + (sum(instance.encode()) % 1000)


class Rpc:
    def __init__(self, port, secret_path):
        self.port, self.secret_path = port, secret_path

    def call(self, req, timeout=600):
        """One request on a fresh connection. Returns (response, raw_bytes,
        t_send_to_last_byte, t_parse)."""
        secret = open(self.secret_path).read().strip()
        s = socket.create_connection(("127.0.0.1", self.port))
        s.settimeout(timeout)
        s.sendall((json.dumps({"auth": secret}) + "\n").encode())
        t0 = time.perf_counter()
        s.sendall((json.dumps(req) + "\n").encode())
        chunks, first = [], None
        while True:
            b = s.recv(1 << 20)
            if not b:
                break
            if first is None:
                first = time.perf_counter() - t0
            chunks.append(b)
            if b.endswith(b"\n"):
                break
        wall = time.perf_counter() - t0
        s.close()
        raw = b"".join(chunks)
        p0 = time.perf_counter()
        resp = json.loads(raw)
        parse = time.perf_counter() - p0
        return resp, len(raw), wall, parse, first


def p95(xs):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(0.95 * (len(xs) - 1))))]


def gen_dir(path, n):
    os.makedirs(path)
    for i in range(n):
        with open(os.path.join(path, f"file_{i:07d}.txt"), "wb"):
            pass


def rss_mb(pid):
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout
    return int(out.strip() or 0) / 1024


def footprint_mb(pid):
    """phys_footprint (dirty memory the kernel charges the process). Unlike
    RSS it drops when the allocator's freed pages are not counted."""
    out = subprocess.run(["footprint", "-p", str(pid), "-f", "bytes"],
                         capture_output=True, text=True).stdout
    for line in out.splitlines():
        if "Footprint:" in line:
            try:
                return int(line.split("Footprint:")[1].split()[0]) / 2**20
            except (IndexError, ValueError):
                return 0.0
    return 0.0


class PeakRss(threading.Thread):
    def __init__(self, pid):
        super().__init__(daemon=True)
        self.pid, self.peak, self.peak_fp, self.stop = pid, 0.0, 0.0, False
        self.fp = threading.Thread(target=self._footprint, daemon=True)

    def _footprint(self):
        # footprint is slower than ps, so it samples on its own cadence
        while not self.stop:
            self.peak_fp = max(self.peak_fp, footprint_mb(self.pid))
            time.sleep(0.2)

    def run(self):
        self.fp.start()
        while not self.stop:
            self.peak = max(self.peak, rss_mb(self.pid))
            time.sleep(0.02)


def listing_req(lib, path, limit, sort="name", offset=None, after=None):
    payload = {"path": {"Physical": {"device_slug": "local", "path": path}},
               "limit": limit, "include_hidden": False, "sort_by": sort,
               "folders_first": False}
    # COR-2 paging fields, sent only when used so the request stays the
    # COR-1 shape against a daemon that predates them.
    if offset is not None:
        payload["offset"] = offset
    if after is not None:
        payload["after"] = after
    return {"Query": {"method": "query:files.directory_listing", "library_id": lib,
            "payload": payload}}


def paged(rpc, lib, path, n, page=200, pages=50, sort="name"):
    """COR-2: first page, then pages 2..n by cursor and by offset (spread
    through the directory). None against a daemon without paging."""
    first = rpc.call(listing_req(lib, path, page, sort))
    out = listing_files(first[0])
    if not out or "next" not in out or out.get("next") is None:
        return None
    res = {"page_size": page, "sort": sort}
    firsts = [rpc.call(listing_req(lib, path, page, sort))[2] for _ in range(30)]
    res["first_page_p50_ms"] = statistics.median(firsts) * 1000
    res["first_page_p95_ms"] = p95(firsts) * 1000
    walls, after, rows, ids = [], out["next"], len(out["files"]), set(f["id"] for f in out["files"])
    for _ in range(pages):
        resp, nbytes, wall, parse, fb = rpc.call(listing_req(lib, path, page, sort, after=after))
        o = listing_files(resp)
        walls.append(wall)
        rows += len(o["files"])
        ids.update(f["id"] for f in o["files"])
        if o["total_count"] != out["total_count"]:
            raise RuntimeError("total_count moved between pages")
        after = o.get("next")
        if not after:
            break
    res["cursor_pages"] = len(walls)
    res["cursor_page_p50_ms"] = statistics.median(walls) * 1000
    res["cursor_page_p95_ms"] = p95(walls) * 1000
    res["cursor_page_max_ms"] = max(walls) * 1000
    res["cursor_rows_unique"] = rows == len(ids)
    step = max(page, (n // pages) // page * page)
    offs = []
    for k in range(1, pages + 1):
        off = min(k * step, max(0, n - page))
        offs.append(rpc.call(listing_req(lib, path, page, sort, offset=off))[2])
    res["offset_page_p50_ms"] = statistics.median(offs) * 1000
    res["offset_page_p95_ms"] = p95(offs) * 1000
    res["offset_page_max_ms"] = max(offs) * 1000
    return res


def listing_files(resp):
    out = resp.get("JsonOk") if isinstance(resp, dict) else None
    return out


def first_names(rpc, lib, path, limit, deadline=300):
    """Poll until a listing returns files (browse walk may answer empty first).
    Returns (seconds to first non-empty, number of polls, last result tuple)."""
    t0 = time.perf_counter()
    polls = 0
    while True:
        polls += 1
        r = rpc.call(listing_req(lib, path, limit))
        out = listing_files(r[0])
        if out is None:
            raise RuntimeError(f"listing error: {str(r[0])[:300]}")
        if out["files"]:
            return time.perf_counter() - t0, polls, r
        if time.perf_counter() - t0 > deadline:
            raise RuntimeError("listing stayed empty")
        time.sleep(0.01)


def run(args):
    root = tempfile.mkdtemp(prefix="cor1-")
    data = os.path.join(root, "data")
    report = {"machine": {}, "sizes": {}}
    report["machine"]["cpu"] = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
    report["machine"]["mem_gb"] = int(subprocess.run(["sysctl", "-n", "hw.memsize"], capture_output=True, text=True).stdout) // 2**30
    port = port_for(INSTANCE)
    inst_dir = os.path.join(data, "instances", INSTANCE)
    daemon = None
    try:
        sizes = [int(x) for x in args.sizes.split(",")]
        for n in sizes:
            t = time.perf_counter()
            gen_dir(os.path.join(root, f"dir{n}"), n)
            print(f"generated {n} files in {time.perf_counter()-t:.1f}s", file=sys.stderr)
        # a small dir of real files for thumbs.request
        thumbdir = os.path.join(root, "thumbs")
        os.makedirs(thumbdir)
        for i in range(512):
            with open(os.path.join(thumbdir, f"img_{i:04d}.jpg"), "wb") as f:
                f.write(b"\xff\xd8\xff\xd9")

        log = open(os.path.join(root, "daemon.out"), "w")
        daemon = subprocess.Popen([args.daemon, "--data-dir", data, "--instance", INSTANCE,
                                   "--no-default-sources"], stdout=log, stderr=log)
        rpc = Rpc(port, os.path.join(inst_dir, "rpc.secret"))
        for _ in range(300):
            try:
                rpc.call("Ping", timeout=5)
                break
            except Exception:
                time.sleep(0.2)
        else:
            raise RuntimeError("daemon did not come up")
        r = rpc.call({"Action": {"method": "action:libraries.create.input", "library_id": None,
                                 "payload": {"name": "cor1", "path": None}}})[0]
        lib = r["JsonOk"]["library_id"]
        report["library_create"] = str(r)[:200]
        peak = PeakRss(daemon.pid); peak.start()
        report["rss_idle_mb"] = rss_mb(daemon.pid)

        for n in sizes:
            path = os.path.join(root, f"dir{n}")
            res = {}
            # Cold: first open triggers the browse walk, answer arrives once indexed.
            # A tiny limit gives "first names" without the 1M JSON cost.
            peak.peak = 0
            t_first, polls, r = first_names(rpc, lib, path, 50)
            res["cold_first_names_s"] = t_first
            res["cold_polls"] = polls
            # Let the walk finish so warm numbers measure a settled index.
            deadline = time.time() + 600
            while time.time() < deadline:
                o = listing_files(rpc.call(listing_req(lib, path, 1))[0])
                if o["total_count"] >= n:
                    break
                time.sleep(0.25)
            res["settled_total_count"] = o["total_count"]
            res["walk_settle_s"] = time.perf_counter() - (time.perf_counter() - 0)  # placeholder replaced below
            del res["walk_settle_s"]
            # Warm first page (limit 50 / 1000) p95 over 30 calls
            for lim in (50, 1000):
                ts = [rpc.call(listing_req(lib, path, lim))[2] for _ in range(30)]
                res[f"warm_limit{lim}_p50_ms"] = statistics.median(ts) * 1000
                res[f"warm_limit{lim}_p95_ms"] = p95(ts) * 1000
            # COR-2 paging (skipped against a daemon without it)
            peak.peak = peak.peak_fp = 0
            res["paged"] = paged(rpc, lib, path, n)
            res["paged_peak_rss_mb"], res["paged_peak_footprint_mb"] = peak.peak, peak.peak_fp
            res["footprint_after_paging_mb"] = footprint_mb(daemon.pid)
            # Full listing (limit null), what EXP-6a will do
            fulls = []
            for _ in range(3):
                peak.peak = 0
                peak.peak_fp = 0
                resp, nbytes, wall, parse, first = rpc.call(listing_req(lib, path, None), timeout=900)
                out = resp["JsonOk"]
                fulls.append({"wall_s": wall, "bytes": nbytes, "parse_s": parse,
                              "first_byte_s": first, "rows": len(out["files"]),
                              "total_count": out["total_count"], "peak_rss_mb": peak.peak,
                              "peak_footprint_mb": peak.peak_fp})
            res["full"] = fulls
            res["full_median_wall_s"] = statistics.median(f["wall_s"] for f in fulls)
            report["sizes"][n] = res

            # Partition write lock (N3): second client lists the same volume
            # (a different folder, same partition) while the first loops on this one.
            other = os.path.join(root, "thumbs")
            first_names(rpc, lib, other, 50)  # make sure it is walked
            base = [rpc.call(listing_req(lib, other, 50))[2] for _ in range(20)]
            stop = threading.Event()
            bg_walls = []

            def hog():
                while not stop.is_set():
                    bg_walls.append(rpc.call(listing_req(lib, path, None), timeout=900)[2])
            th = threading.Thread(target=hog); th.start()
            time.sleep(0.2)
            during = [rpc.call(listing_req(lib, other, 50))[2] for _ in range(20)]
            stop.set(); th.join()
            res["n3_small_listing_alone_p95_ms"] = p95(base) * 1000
            res["n3_small_listing_during_full_p95_ms"] = p95(during) * 1000
            res["n3_small_listing_during_full_max_ms"] = max(during) * 1000
            res["n3_background_full_walls_s"] = bg_walls

            # Cold open of a *second* window onto the same dir while first lists it
            # is covered above (same partition); nothing more here.

        # S5: thumbs.request with 512 paths
        # thumbs.request resolves nothing outside a tracked source, so track the folder
        # and wait until its index holds all 512 files.
        tk = rpc.call({"Action": {"method": "action:sources.track.input", "library_id": lib,
                                  "payload": {"path": thumbdir, "name": "thumbs"}}})[0]
        report["sources_track"] = str(tk)[:300]
        thumbdir = tk["JsonOk"]["root"]  # the volume's own spelling of the path
        deadline = time.time() + 120
        while time.time() < deadline:
            o = listing_files(rpc.call(listing_req(lib, thumbdir, 1))[0])
            if o and o["total_count"] >= 512:
                break
            time.sleep(0.25)
        time.sleep(3)  # let the tracking job settle
        paths = [{"Physical": {"device_slug": "local", "path": os.path.join(thumbdir, f"img_{i:04d}.jpg")}} for i in range(512)]
        treq = {"Action": {"method": "action:thumbs.request.input", "library_id": lib, "payload": {"paths": paths}}}
        tr = []
        for _ in range(10):
            resp, nbytes, wall, parse, first = rpc.call(treq)
            tr.append(wall)
        report["thumbs_request_512"] = {"samples_ms": [t * 1000 for t in tr],
                                        "p50_ms": statistics.median(tr) * 1000,
                                        "p95_ms": p95(tr) * 1000,
                                        "response_head": str(resp)[:300],
                                        "tiles_resolved": sum(1 for t in (resp.get("JsonOk") or {}).get("tiles", []) if t)}
        peak.stop = True
        report["peak_rss_overall_mb"] = peak.peak
        print(json.dumps(report, indent=2))
    finally:
        if daemon:
            daemon.terminate()
            try:
                daemon.wait(20)
            except Exception:
                daemon.kill()
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
        else:
            print(f"kept {root}", file=sys.stderr)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--daemon", required=True)
    r.add_argument("--sizes", default="100000,1000000")
    r.add_argument("--keep", action="store_true")
    a = ap.parse_args()
    run(a)
