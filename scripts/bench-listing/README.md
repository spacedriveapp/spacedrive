# bench-listing

COR-2 paging bench for `files.directory_listing` and `thumbs.request`. Not shipped.

**macOS only.** It uses `footprint` and `sysctl machdep`, and exits at startup on any other OS.

```
python3 scripts/bench-listing/bench.py run --daemon target/release/sd-daemon [--sizes 100000,1000000]
python3 scripts/bench-listing/bench.py rebuild --daemon target/release/sd-daemon
```

Each run starts its own daemon on a private instance (`cor1bench`) and a fresh temp data dir, prints a JSON report, and deletes everything in a `finally` block (`--keep` on `run` keeps the temp dir). It refuses to start if the instance's RPC port is already in use, so it never talks to your own daemon or data dir.
