#!/usr/bin/env node
// Checks the `thumbs` filter and the top-level trigger paths of client-ci.yml
// against sample paths. Matching follows dorny/paths-filter v3 (picomatch with
// {dot: true}; a file selects a filter when any pattern matches). The trigger
// lists are matched the same way, a close stand-in for GitHub's path globs.
// Run: NODE_PATH=<dir with picomatch and js-yaml> node thumbs-filter-test.js
const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const picomatch = require("picomatch");

const wf = yaml.load(
  fs.readFileSync(path.join(__dirname, "../workflows/client-ci.yml"), "utf8"),
);
const on = wf.on || wf[true];
const step = wf.jobs.changes.steps.find((s) => s.id === "filter");
const thumbs = yaml.load(step.with.filters).thumbs;
const matches = (pats, f) => pats.some((p) => picomatch(p, { dot: true })(f));

const covered = [
  // existing
  "apps/native/crates/thumbs/src/lib.rs",
  "apps/native/Cargo.toml",
  "apps/native/Cargo.lock",
  "Cargo.toml",
  "crates/pvcache/src/lib.rs",
  ".github/workflows/client-ci.yml",
  // added
  "apps/native/crates/model/src/lib.rs",
  "apps/native/crates/services/src/lib.rs",
  "apps/native/crates/theme/src/lib.rs",
  "apps/native/crates/ui/src/lib.rs",
  "crates/sd-client/src/lib.rs",
  "crates/sd-core-types/src/lib.rs",
  "apps/native/rust-toolchain.toml",
  "rust-toolchain.toml",
  ".github/actions/setup-rust/action.yml",
];
const unrelated = [
  "apps/web/src/x.ts",
  "docs/readme.md",
  "crates/sd-core/src/lib.rs",
  "Cargo.lock",
  "apps/native/crates/explorer/src/lib.rs",
];
let fail = 0;
const check = (ok, msg) => {
  console.log(`${ok ? "PASS" : "FAIL"} ${msg}`);
  if (!ok) fail++;
};
for (const f of covered) {
  check(matches(thumbs, f), `thumbs selects ${f}`);
  for (const ev of ["push", "pull_request"]) {
    check(matches(on[ev].paths, f), `  ${ev} trigger admits ${f}`);
  }
}
for (const f of unrelated) check(!matches(thumbs, f), `thumbs ignores ${f}`);
process.exit(fail ? 1 : 0);
