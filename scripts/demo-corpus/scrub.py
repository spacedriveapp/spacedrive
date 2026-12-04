#!/usr/bin/env python3
"""Replace the builder's device details in a snapshot with a neutral profile.

The daemon records the machine it runs on: hostname and hardware. A published
snapshot should not carry those, so this rewrites them in device.json, in the
library's devices table and in the sync log's copy of the device row. Run it
with the daemon stopped. The daemon detects its real machine again on its next
start, so a consumer's copy shows the consumer's own hardware.
"""
import argparse
import glob
import json
import os
import sqlite3

NAME = "Demo device"
SLUG = "demo-device"
CLEARED = [
    "hardware_model", "cpu_model", "cpu_cores_physical", "cpu_cores_logical", "cpu_frequency_mhz",
    "memory_total_bytes", "form_factor", "manufacturer", "gpu_models", "boot_disk_type",
    "boot_disk_capacity_bytes", "swap_total_bytes",
]


def scrub_device_json(inst):
    path = os.path.join(inst, "device.json")
    with open(path) as f:
        doc = json.load(f)
    doc["name"] = NAME
    doc["slug"] = SLUG
    for key in CLEARED:
        if key in doc:
            doc[key] = None
    with open(path, "w") as f:
        json.dump(doc, f, indent=2)


def scrub_library(db):
    con = sqlite3.connect(db)
    sets = ", ".join(f"{key} = NULL" for key in CLEARED)
    con.execute(f"update devices set name = ?, slug = ?, {sets}", (NAME, SLUG))
    con.commit()
    con.close()


def scrub_sync(db):
    con = sqlite3.connect(db)
    rows = con.execute("select hlc, data from shared_changes where model_type = 'device'").fetchall()
    for hlc, data in rows:
        doc = json.loads(data)
        if "name" in doc:
            doc["name"] = NAME
        if "slug" in doc:
            doc["slug"] = SLUG
        for key in CLEARED:
            if key in doc:
                doc[key] = None
        con.execute("update shared_changes set data = ? where hlc = ?", (json.dumps(doc, separators=(",", ":")), hlc))
    con.commit()
    con.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data-dir", required=True)
    ap.add_argument("--instance", default="demo")
    args = ap.parse_args()
    inst = os.path.join(args.data_dir, "instances", args.instance)
    scrub_device_json(inst)
    for lib in glob.glob(os.path.join(inst, "libraries", "*.sdlibrary")):
        scrub_library(os.path.join(lib, "library.db"))
        sync = os.path.join(lib, "sync.db")
        if os.path.exists(sync):
            scrub_sync(sync)
        # Rewritten rows leave their old bytes in free pages until a vacuum.
        for name in ("library.db", "sync.db", "jobs.db"):
            path = os.path.join(lib, name)
            if os.path.exists(path):
                con = sqlite3.connect(path)
                con.execute("vacuum")
                con.close()


if __name__ == "__main__":
    main()
