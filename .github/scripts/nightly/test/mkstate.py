#!/usr/bin/env python3
"""Builds a mock GitHub state dir for gate.sh (argv[1]=dir, argv[2]=scenario json).
Artifact zips are real zips, so their digests differ from the digests of the files
inside them. Everything is local; nothing touches the network."""
import hashlib, io, json, os, sys, zipfile

S = sys.argv[1]
o = json.loads(sys.argv[2]) if len(sys.argv) > 2 else {}
A = os.path.join(S, "api"); os.makedirs(A, exist_ok=True)
def put(key, val, raw=False):
    with open(os.path.join(A, key), "wb" if raw else "w") as f:
        f.write(val) if raw else f.write(val if isinstance(val, str) else json.dumps(val))
sh = lambda b: hashlib.sha256(b).hexdigest()
NEW = o.get("sha", "929b1e90" + "a" * 32)          # this run's commit
REL = o.get("rel", "bf14e1c4" + "b" * 32)           # commit the release was published at
TAG = o.get("tag", REL)
NS = o.get("nightly_sha", REL)
NOTES = o.get("notes", REL)
RCOMMIT = o.get("rec_commit", REL)
RUN = 4242
plats = ["macos-aarch64", "linux-x86_64", "windows-x86_64"]
arts, rec_arts, assets, aid = [], [], [], 100
def build(commit, i, p, zid):
    exe = ".exe" if p.startswith("windows") else ""
    files = {}
    for b in ("sd", "sd-daemon"):
        n = f"{b}-{p}{exe}"; data = f"binary {n} {commit}".encode()
        files[n] = data; files[n + ".sha256"] = f"{sh(data)}  {n}\n".encode()
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for n, d in files.items(): z.writestr(n, d)
    zb = buf.getvalue()
    put(f"actions__artifacts__{zid}__zip", zb, raw=True)
    return files, zb
# Run 5000 is this run: what it built for NEW, not yet on the release.
new_arts = []
for i, p in enumerate(plats):
    _, zb = build(NEW, i, p, 600 + i)
    new_arts.append({"id": 600 + i, "name": f"nightly-{p}", "digest": "sha256:" + sh(zb), "expired": False})
put("actions__runs__5000__artifacts", {"artifacts": new_arts})
for i, p in enumerate(plats):
    zid = 500 + i
    files, zb = build(REL, i, p, zid)
    arts.append({"id": zid, "name": f"nightly-{p}", "digest": "sha256:" + sh(zb), "expired": False})
    rec_arts.append({"id": zid, "name": f"nightly-{p}", "digest": "sha256:" + sh(zb),
                     "files": [{"name": n, "sha256": sh(d)} for n, d in sorted(files.items())]})
    for n, d in files.items():
        aid += 1; assets.append({"id": aid, "name": n, "digest": "sha256:" + sh(d)})
nsha = (NS + "\n").encode(); aid += 1
assets.append({"id": aid, "name": "nightly.sha", "digest": "sha256:" + sh(nsha)}); put(f"releases__assets__{aid}", nsha, raw=True)
record = {"schema": 1, "repository": "o/r", "run_id": RUN, "run_attempt": 1, "commit": RCOMMIT,
          "artifacts": rec_arts, "metadata": [{"name": "nightly.sha", "sha256": sh(nsha)}]}
if o.get("record_digest_mismatch"): record["artifacts"][0]["digest"] = "sha256:" + "0" * 64
if o.get("record_file_mismatch"): record["artifacts"][1]["files"][0]["sha256"] = "1" * 64
if o.get("stale_sha256_asset"):   # a .sha256 asset that differs from the record
    for a in assets:
        if a["name"].endswith(".sha256"): a["digest"] = "sha256:" + "2" * 64; break
if o.get("missing_asset"): assets = [a for a in assets if a["name"] != "sd-linux-x86_64"]
if o.get("extra_asset"): assets.append({"id": 999, "name": "evil.bin", "digest": "sha256:" + "3" * 64})
if o.get("no_nightly_sha"):
    assets = [a for a in assets if a["name"] != "nightly.sha"]
if not o.get("no_record"):
    rb = json.dumps(record).encode(); aid += 1
    assets.append({"id": aid, "name": "nightly-provenance.json", "digest": "sha256:" + sh(rb)}); put(f"releases__assets__{aid}", rb, raw=True)
if o.get("incident"):   # run 52904260427: a --clobber upload of NEW died midway
    gone = {"sd-linux-x86_64", "sd-daemon-macos-aarch64", "sd-daemon-linux-x86_64", "sd-daemon-windows-x86_64.exe"}
    assets = [a for a in assets if a["name"] not in gone]
    for a in assets:
        if a["name"].startswith("sd-daemon-") and a["name"].endswith(".sha256"):
            n = a["name"][:-len(".sha256")]
            a["digest"] = "sha256:" + sh(f"{sh(f'binary {n} {NEW}'.encode())}  {n}\n".encode())
    NOTES = NEW
for n in o.get("leftovers", []):
    aid += 1; assets.append({"id": aid, "name": n, "digest": None})
if not o.get("no_release"):
    put("releases__tags__nightly", {"id": 1, "name": "Nightly " + NOTES[:12],
        "body": f"Rolling nightly build of the CLI and daemon from `main` at {NOTES}." + ("" if o.get("old_notes") else "\n\nThis release is edited in place"), "assets": assets})
if o.get("annotated"):
    put("git__ref__tags__nightly", {"object": {"type": "tag", "sha": "c" * 40}})
    put(f"git__tags__{'c'*40}", {"object": {"type": "commit", "sha": TAG}})
elif not o.get("no_tag"):
    put("git__ref__tags__nightly", {"object": {"type": "commit", "sha": TAG}})
put(f"actions__runs__{RUN}", {"path": o.get("run_path", ".github/workflows/nightly.yml") + "@refs/heads/main",
    "head_branch": o.get("run_branch", "main"), "head_sha": o.get("run_head", RCOMMIT), "event": "push"})
bc = o.get("build_conclusion", "success")
put(f"actions__runs__{RUN}__attempts__1__jobs", {"jobs": [{"name": f"Build {p}", "conclusion": bc} for p in plats]})
live = [dict(a) for a in arts]
if o.get("art_digest_mismatch"): live[0]["digest"] = "sha256:" + "4" * 64
if o.get("art_expired"): live[0]["expired"] = True
if o.get("art_no_digest"): live[0]["digest"] = None
put(f"actions__runs__{RUN}__artifacts", {"artifacts": live})
if o.get("run_gone"): os.remove(os.path.join(A, f"actions__runs__{RUN}"))
if o.get("api_error"): put(o["api_error"], "__FAIL__")
json.dump({"new": NEW}, open(os.path.join(S, "meta.json"), "w"))
