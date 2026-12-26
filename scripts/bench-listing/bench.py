#!/usr/bin/env python3
"""COR-2 paging bench client: measures files.directory_listing (first page,
cursor and offset paging, full listing, first page after a folder change) and
thumbs.request against an isolated sd-daemon over the RPC TCP port. Not shipped.

macOS only: it samples memory with `footprint` and reads the CPU and memory
size with `sysctl machdep`/`hw.memsize`. On any other OS it exits at startup.

Usage: bench.py run --daemon target/release/sd-daemon [--sizes 100000,1000000]
       bench.py rebuild --daemon target/release/sd-daemon
The script generates the folders, starts a daemon on a private instance and
data dir (a fresh temp dir, never the default data dir), runs every
measurement, prints a JSON report, then deletes it all. It refuses to start if
the instance's RPC port is already taken, so it cannot reach a running daemon.
"""
import argparse, json, os, resource, shutil, socket, statistics, subprocess
import sys, tempfile, threading, time, uuid

CONNECT_TIMEOUT = 10

INSTANCE = "cor1bench"


def port_for(instance):
    return 6970 + (sum(instance.encode()) % 1000)


def preflight(args):
    """Fail early off macOS, or if something already listens on our port."""
    if sys.platform != "darwin":
        sys.exit(f"bench.py is macOS-only (needs `footprint` and `sysctl machdep`); "
                 f"this is {sys.platform}.")
    port = port_for(INSTANCE)
    try:
        socket.create_connection(("127.0.0.1", port), timeout=1).close()
    except OSError:
        return
    sys.exit(f"port {port} (instance {INSTANCE}) is already in use; refusing to "
             f"start so the bench cannot touch another daemon.")


class Rpc:
    def __init__(self, port, secret_path):
        self.port, self.secret_path = port, secret_path

    def call(self, req, timeout=600):
        """One request on a fresh connection. Returns (response, raw_bytes,
        t_send_to_last_byte, t_parse)."""
        secret = open(self.secret_path).read().strip()
        s = socket.create_connection(("127.0.0.1", self.port), timeout=CONNECT_TIMEOUT)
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


def start_daemon(args, root):
    """Start an isolated daemon, create a library. Returns (daemon, rpc, lib)."""
    data = os.path.join(root, "data")
    inst_dir = os.path.join(data, "instances", INSTANCE)
    log = open(os.path.join(root, "daemon.out"), "w")
    daemon = subprocess.Popen([args.daemon, "--data-dir", data, "--instance", INSTANCE,
                               "--no-default-sources"], stdout=log, stderr=log)
    rpc = Rpc(port_for(INSTANCE), os.path.join(inst_dir, "rpc.secret"))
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
    return daemon, rpc, r["JsonOk"]["library_id"]


def stats(xs):
    xs_sorted = sorted(xs)
    return {"n": len(xs), "mean_ms": statistics.fmean(xs) * 1000,
            "p50_ms": statistics.median(xs) * 1000, "p95_ms": p95(xs) * 1000,
            "p99_ms": xs_sorted[min(len(xs) - 1, int(round(0.99 * (len(xs) - 1))))] * 1000,
            "max_ms": max(xs) * 1000, "over_100ms": sum(1 for x in xs if x > 0.1),
            "sum_s": sum(xs)}


def rebuild(args):
    """COR-2 gate: the first page after the folder changes, when the cached
    order must be rebuilt. Warm the order, change the folder on disk so the
    watcher invalidates it, then time the first page that reflects the change
    (its total_count moved). A second client lists a small folder on the same
    volume throughout the rebuild."""
    root = tempfile.mkdtemp(prefix="cor2-")
    report = {"sizes": {}}
    daemon = None
    try:
        sizes = [int(x) for x in args.sizes.split(",")]
        for n in sizes:
            gen_dir(os.path.join(root, f"dir{n}"), n)
        other = os.path.join(root, "small")
        os.makedirs(other)
        for i in range(512):
            open(os.path.join(other, f"s_{i:04d}.txt"), "wb").close()
        daemon, rpc, lib = start_daemon(args, root)
        def track(folder, name):
            # a tracked source is watched, so a change on disk reaches the arena
            tk = rpc.call({"Action": {"method": "action:sources.track.input", "library_id": lib,
                                      "payload": {"path": folder, "name": name}}})[0]
            return tk["JsonOk"]["root"]  # the volume's own spelling of the path
        other = track(other, "small")
        first_names(rpc, lib, other, 50)
        for n in sizes:
            path = track(os.path.join(root, f"dir{n}"), f"dir{n}")
            first_names(rpc, lib, path, 50)
            while listing_files(rpc.call(listing_req(lib, path, 1))[0])["total_count"] < n:
                time.sleep(0.25)
            time.sleep(args.settle)  # let the tracking job finish so the watcher is not queued behind it
            res = {}
            for limit in (200, 50):
                rebuilds, stale, secondary, ops = [], [], [], []
                count, made = listing_files(rpc.call(listing_req(lib, path, 1))[0])["total_count"], []
                for k in range(args.iters):
                    # warm the order, and confirm it is warm
                    rpc.call(listing_req(lib, path, limit))
                    warm = rpc.call(listing_req(lib, path, limit))[2]
                    # change the folder: two creates for each delete
                    if k % 3 == 2 and made:
                        os.remove(made.pop()); count -= 1; ops.append("delete")
                    else:
                        f = os.path.join(path, f"zz_new_{limit}_{k}.txt")
                        open(f, "wb").close(); made.append(f); count += 1; ops.append("create")
                    # second client, throughout the rebuild
                    stop, lat = threading.Event(), []

                    def second():
                        while not stop.is_set():
                            lat.append(rpc.call(listing_req(lib, other, 50))[2])
                    th = threading.Thread(target=second); th.start()
                    misses = 0
                    t0 = time.perf_counter()
                    while True:
                        resp, nbytes, wall, parse, fb = rpc.call(listing_req(lib, path, limit))
                        if listing_files(resp)["total_count"] == count:
                            break
                        misses += 1  # served from the order the change should have invalidated
                        if time.perf_counter() - t0 > 120:
                            raise RuntimeError(f"the folder change never reached the listing: op={ops[-1]} k={k} limit={limit} expected={count} saw={listing_files(resp)['total_count']}")
                        time.sleep(0.01)
                    stop.set(); th.join()
                    rebuilds.append(wall)
                    stale.append(misses)
                    secondary.extend(lat)
                    # the order is now rebuilt: the next page is warm again
                    after = rpc.call(listing_req(lib, path, limit))[2]
                    time.sleep(0.3)
                res[f"limit{limit}"] = {
                    "first_page_after_change": stats(rebuilds),
                    "stale_polls_before_invalidation": stale,
                    "ops": ops,
                    "second_client_small_during_rebuild": stats(secondary) if secondary else None,
                }
            base = [rpc.call(listing_req(lib, other, 50))[2] for _ in range(20)]
            res["second_client_small_alone"] = stats(base)
            report["sizes"][n] = res
        print(json.dumps(report, indent=2))
    finally:
        if daemon:
            daemon.terminate()
            try:
                daemon.wait(20)
            except Exception:
                daemon.kill()
        try:
            print(open(os.path.join(root, "daemon.out")).read()[-3000:], file=sys.stderr)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)


def sibling(args):
    return _sibling(args)


def _sibling(args):
    """SD-80: cursor pages of a large folder while an indexing walk writes a
    sibling folder into the same partition: the browse walk opening the
    sibling makes. Before per-directory invalidation every write in the
    partition dropped the folder's cached order, so a page rebuilt it; after,
    the pages stay page-sized. Only full pages of the settled folder are
    timed. Also records the folder's cold open, measured as `run` measures
    it. (Tracking the sibling as a source is not used: it rebinds the browse
    partition and the folder lists empty meanwhile, on main as well.)"""
    root = tempfile.mkdtemp(prefix="sd80-")
    report = {"sizes": {}}
    daemon = None
    try:
        sizes = [int(x) for x in args.sizes.split(",")]
        for n in sizes:
            gen_dir(os.path.join(root, f"dir{n}"), n)
        t = time.perf_counter()
        sib = os.path.join(root, "sibling")
        gen_dir(sib, args.sibling_files)
        print(f"generated sibling in {time.perf_counter()-t:.1f}s", file=sys.stderr)
        daemon, rpc, lib = start_daemon(args, root)
        for n in sizes:
            path = os.path.join(root, f"dir{n}")
            res = {}
            t_first, polls, _ = first_names(rpc, lib, path, 50)
            res["cold_first_names_s"] = t_first
            res["cold_polls"] = polls
            while listing_files(rpc.call(listing_req(lib, path, 1))[0])["total_count"] < n:
                time.sleep(0.25)
            time.sleep(args.settle)
            # Warm the order and time quiet pages, for comparison.
            first = listing_files(rpc.call(listing_req(lib, path, args.page))[0])
            quiet, after = [], first["next"]
            for _ in range(args.pages):
                resp, _, wall, _, _ = rpc.call(listing_req(lib, path, args.page, after=after))
                quiet.append(wall)
                after = listing_files(resp)["next"]
            res["quiet_cursor_pages"] = stats(quiet)
            # Open the sibling once, which dispatches its browse walk, then
            # page the folder by cursor while the walk writes the partition.
            opened = listing_files(rpc.call(listing_req(lib, sib, 1))[0])
            res["sibling_count_at_open"] = opened["total_count"] if opened else None
            during, walking, t0 = [], [], time.perf_counter()
            after = first["next"]
            short, done_at = 0, None
            while time.perf_counter() - t0 < args.window:
                resp, _, wall, _, _ = rpc.call(listing_req(lib, path, args.page, after=after))
                out = listing_files(resp)
                if out is None:
                    raise RuntimeError(f"listing error: {str(resp)[:300]}")
                # Only a full page of the settled folder counts as a page.
                if out["total_count"] != first["total_count"] or len(out["files"]) != args.page:
                    short += 1
                    after = first["next"]
                    if short > 1000:
                        raise RuntimeError(f"pages came back short: {str(out)[:300]}")
                    continue
                during.append(wall)
                after = out.get("next") or first["next"]
                if len(during) % 50 == 0:
                    # The walk is done once the sibling lists every file.
                    o = listing_files(rpc.call(listing_req(lib, sib, 1))[0])
                    seen = o["total_count"] if o else 0
                    walking.append((round(time.perf_counter() - t0, 2), seen))
                    if seen >= args.sibling_files:
                        done_at = time.perf_counter() - t0
                        break
            res["pages_during_sibling_walk"] = stats(during)
            res["pages_during_sibling_walk_samples_ms"] = [round(w * 1000, 1) for w in during[:400]]
            res["short_pages_skipped"] = short
            res["sibling_walk_done_s"] = done_at
            res["sibling_walk_progress"] = walking[:: max(1, len(walking) // 20)]
            res["sibling_files"] = args.sibling_files
            # Watcher churn: files created and removed in the sibling folder,
            # each one an arena write in the folder's partition.
            stop, made = threading.Event(), []

            def churn():
                k = 0
                while not stop.is_set():
                    f = os.path.join(sib, f"zz_churn_{k}.txt")
                    open(f, "wb").close(); made.append(f); k += 1
                    if k % 3 == 0:
                        os.remove(made.pop(0))
                    time.sleep(args.churn_every)
            th = threading.Thread(target=churn); th.start()
            time.sleep(2)  # let the watcher start delivering
            churned, after, t1 = [], first["next"], time.perf_counter()
            try:
                while time.perf_counter() - t1 < args.churn_window:
                    resp, _, wall, _, _ = rpc.call(listing_req(lib, path, args.page, after=after))
                    out = listing_files(resp)
                    if out is None or out["total_count"] != first["total_count"] or len(out["files"]) != args.page:
                        after = first["next"]
                        continue
                    churned.append(wall)
                    after = out.get("next") or first["next"]
            finally:
                stop.set(); th.join()
            res["pages_during_sibling_churn"] = stats(churned) if churned else None
            res["churn_files_made"] = len(made)
            o = listing_files(rpc.call(listing_req(lib, sib, 1))[0])
            res["sibling_count_after_churn"] = o["total_count"] if o else None
            report["sizes"][n] = res
        print(json.dumps(report, indent=2))
    finally:
        if daemon:
            daemon.terminate()
            try:
                daemon.wait(20)
            except Exception:
                daemon.kill()
        try:
            print(open(os.path.join(root, "daemon.out")).read()[-2000:], file=sys.stderr)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--daemon", required=True)
    r.add_argument("--sizes", default="100000,1000000")
    r.add_argument("--keep", action="store_true")
    rb = sub.add_parser("rebuild", help="first page after a folder change")
    rb.add_argument("--daemon", required=True)
    rb.add_argument("--sizes", default="100000,1000000")
    rb.add_argument("--iters", type=int, default=20)
    rb.add_argument("--settle", type=float, default=30)
    sb = sub.add_parser("sibling", help="cursor pages while a sibling tree is indexed")
    sb.add_argument("--daemon", required=True)
    sb.add_argument("--sizes", default="1000000")
    sb.add_argument("--sibling-files", type=int, default=500000)
    sb.add_argument("--page", type=int, default=200)
    sb.add_argument("--pages", type=int, default=50)
    sb.add_argument("--window", type=float, default=180, help="most seconds of paging during the walk")
    sb.add_argument("--settle", type=float, default=10)
    sb.add_argument("--churn-window", type=float, default=30, help="seconds of paging during watcher churn")
    sb.add_argument("--churn-every", type=float, default=0.05, help="seconds between churn writes")
    a = ap.parse_args()
    preflight(a)
    {"rebuild": rebuild, "sibling": sibling, "run": run}[a.cmd](a)
