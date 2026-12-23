// HRN-1 render driver. Usage:
//   node render.mjs            build page, render every scene x state x theme into ../png, write ../manifest.json
//   node render.mjs --verify   re-render into a temp dir and compare sha256 against ../manifest.json
// SCENES=<regex> limits either mode to matching scene ids. A filtered render replaces only the matching
// scenes' PNGs and manifest entries; everything else in ../png and ../manifest.json is left as is.
// Non-verify runs render into a temp dir and touch ../png and ../manifest.json only if every capture succeeded.
// HRN1_TEST_FAIL_SCENE=<scene id> is a test-only hook: the first capture of that scene throws and the queue stops,
// to prove a failed run leaves ../png and ../manifest.json untouched. HRN1_TEST_FAIL_SCENE=@swap (no scene id starts
// with "@") instead makes a full run's second swap rename (temp png -> ../png) throw, to prove the old ../png is put back;
// it only applies to a full non-verify run, and with SCENES or --verify the run exits 1 at startup.
// Never set it for a real render.
// SIGINT/SIGTERM only clean up: remove this run's temp dir and manifest temp file, close the browser, exit 130/143.
// A signal that arrives during the (synchronous) commit is handled once the commit has finished: the commit is
// kept and the run still exits 130/143.
import { chromium } from "playwright-core";
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import { execSync, execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.resolve(here, "..");
const PNG = path.join(OUT, "png");
const q = (p) => `'${p.replace(/'/g, `'\\''`)}'`;
// The recovery banner for a previous png/ left at `old` (png.old in a temp dir) that was not put back.
// Its first line alone carries the state, the png.old path and both recovery commands.
function recoveryBanner(old, dir) {
  const missing = !fs.existsSync(PNG);
  const mv = `${missing ? "" : `rm -rf ${q(PNG)} && `}mv ${q(old)} ${q(PNG)}`;
  const git = `git -C ${q(OUT)} restore -- png manifest.json && git -C ${q(OUT)} clean -fd -- png`;
  const bar = "!".repeat(100);
  return [
    missing ? `!!! HRN-1: png/ is MISSING. The previous png/ is at ${old} -- restore it with: ${mv} -- or from git: ${git}`
      : `!!! HRN-1: an orphaned previous png/ is at ${old} and png/ exists -- to put it back: ${mv} -- or from git: ${git}`,
    bar,
    `!!! previous png/ (kept, not deleted): ${old}`,
    `!!! restore it:          ${mv} && rm -rf ${q(dir)}`,
    `!!! or take it from git: ${git} && rm -rf ${q(dir)}`,
    `!!!   (git drops any uncommitted png/ changes; prefer the mv)`,
    `!!! Until ${dir} is resolved, render.mjs refuses to start.`,
    bar,
  ].join("\n");
}
const verify = process.argv.includes("--verify");
const DPR = 2, THEMES = ["dark", "light"], WORKERS = Number(process.env.WORKERS ?? 1);
const FILTER = process.env.SCENES ? new RegExp(process.env.SCENES) : null;
const TEST_FAIL_SCENE = process.env.HRN1_TEST_FAIL_SCENE || null; // test-only, see header
const TEST_FAIL_SWAP = TEST_FAIL_SCENE === "@swap"; // test-only, see header
// A temp dir that still holds png.old is a previous png/ that a run could not put back. Refuse every mode
// before any rendering or deletion, and never touch it.
for (const d of fs.existsSync(OUT) ? fs.readdirSync(OUT) : []) {
  const old = path.join(OUT, d, "png.old");
  if (d.startsWith(".hrn1-render-") && fs.existsSync(old)) { console.error(recoveryBanner(old, path.join(OUT, d))); process.exit(1); }
}
if (TEST_FAIL_SWAP && (FILTER || verify)) { console.error("HRN1_TEST_FAIL_SCENE=@swap only applies to a full non-verify run (no SCENES, no --verify)"); process.exit(1); }

// The 32 @spacedrive/primitives exports packages/interface imports (research 11, App. B section 9).
const USED = ["Button", "CircleButton", "Popover", "Input", "Dialog", "SelectOption", "Switch", "DropdownMenu", "Label", "Select", "Tooltip", "SelectPill", "OptionListItem", "OptionList", "ShinyButton", "Dialogs", "CircleButtonGroup", "SearchBar", "Toaster", "TooltipProvider", "PasswordInput", "ProgressBar", "RadixCheckbox", "Slider", "TabBarItem", "ToggleGroup", "toast", "dialogManager", "useDialog", "UseDialogProps", "usePopover", "TabBar"];
// Class names that are styling hooks / markers by design, not Tailwind utilities.
const MARKERS = new Set(["form-check-input", "noise", "with-rounded-2px-border-images", "TooltipContent", "progress-stroke", "indeterminate-progress-bar", "indeterminate-progress-bar__progress", "cool-shadow", "checkerboard"]);

const MANIFEST = path.join(OUT, "manifest.json");
const oldManifest = fs.existsSync(MANIFEST) ? JSON.parse(fs.readFileSync(MANIFEST, "utf8")) : null;
if ((verify || FILTER) && !oldManifest) { console.error(`${MANIFEST} is missing; --verify and SCENES need an existing manifest`); process.exit(1); }
// The baseline browser, e.g. "160.0.8195.19" from "chrome-headless-shell 160.0.8195.19".
const wantBrowser = oldManifest?.render?.browser?.split(" ").pop() || null;
if (oldManifest && !wantBrowser) { console.error(`${MANIFEST} has no render.browser, so the browser build cannot be checked; to rebaseline, delete it and run a full render (see README)`); process.exit(1); }

// Find the chrome-headless-shell to launch: CHROME_PATH, else the Playwright-cache build whose version matches
// the manifest's render.browser, else Playwright's own default for this playwright-core version.
const chromePath = (() => {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const cache = process.env.PLAYWRIGHT_BROWSERS_PATH
    || (process.platform === "darwin" ? path.join(os.homedir(), "Library/Caches/ms-playwright")
      : process.platform === "win32" ? path.join(process.env.LOCALAPPDATA ?? os.homedir(), "ms-playwright")
      : path.join(process.env.XDG_CACHE_HOME ?? path.join(os.homedir(), ".cache"), "ms-playwright"));
  const exe = process.platform === "win32" ? "chrome-headless-shell.exe" : "chrome-headless-shell";
  const builds = [];
  if (fs.existsSync(cache)) for (const d of fs.readdirSync(cache)) {
    if (!d.startsWith("chromium_headless_shell-")) continue;
    const dir = path.join(cache, d);
    for (const sub of fs.readdirSync(dir)) {
      const bin = path.join(dir, sub, exe);
      if (!fs.existsSync(bin)) continue;
      // execFileSync takes argv, not a shell string: spaces in the path need no quoting.
      let version = null;
      try { version = execFileSync(bin, ["--version"], { timeout: 20000, encoding: "utf8" }).trim().split(" ").pop(); } catch {}
      builds.push({ bin, version });
    }
  }
  // Without a baseline there is nothing to match; never pick a build whose version probe failed (null).
  const match = wantBrowser && builds.find((b) => b.version === wantBrowser);
  if (match) return match.bin;
  if (builds.length && wantBrowser) console.error(`no cached chrome-headless-shell is ${wantBrowser}; found ${builds.map((b) => `${b.version ?? "?"} (${b.bin})`).join(", ")}`);
  return undefined; // Playwright default: chromium.executablePath() / its bundled headless shell.
})();

// Always rebuild: a stale dist/ would verify an old page against the current sources. Vite's stderr is captured and
// printed only if the build fails, so a run's own messages (above all the png/ MISSING banner) come first.
try { execSync("npx vite build", { cwd: here, stdio: ["ignore", "ignore", "pipe"], timeout: 300000 }); }
catch (e) { if (e.stderr?.length) process.stderr.write(e.stderr); console.error(`vite build failed: ${String(e.message).split("\n")[0]}`); process.exit(1); }

const dist = path.join(here, "dist");
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".woff": "font/woff" };

// Move a file, falling back to copy + delete across filesystems.
function moveFile(from, to) {
  fs.mkdirSync(path.dirname(to), { recursive: true });
  try { fs.renameSync(from, to); } catch (e) { if (e.code !== "EXDEV") throw e; fs.copyFileSync(from, to); fs.rmSync(from); }
}
function* walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) yield* walk(p); else if (e.isFile()) yield p;
  }
}
let server, browser, tmpDir = null, manifestTmp = null, stopping = false, stopCode = 1;
// Set only while png/ has been moved aside and the new png/ is not yet in place: { old } is where png/ went.
let swap = null;

// The manifest is written via a sibling temp file (staged before the PNG commit) and renamed after it,
// so it is never half-written. A failed write removes the temp file.
function stageManifest(json) {
  manifestTmp = MANIFEST + ".tmp-" + process.pid;
  try { fs.writeFileSync(manifestTmp, json); }
  catch (e) { fs.rmSync(manifestTmp, { force: true }); manifestTmp = null; throw e; }
}
function commitManifest() { fs.renameSync(manifestTmp, MANIFEST); manifestTmp = null; }

// Put the previous png/ back if a swap stopped halfway. Only ever restores the old dir; never moves anything new in,
// and never deletes the old dir unless png/ was put back from it. Tries a rename, then a copy, then the rename
// again. Failed steps are printed after the outcome, so on total failure the recovery banner is the run's first
// line. On total failure the temp dir holding png.old becomes `orphan`: tmpDir is cleared so no cleanup (finally,
// signal handler) deletes it, and every later run refuses to start until it is resolved (startup check above).
// Returns true once png/ holds the previous tree; false if png/ already existed (old tree kept as an orphan);
// throws if png/ is still missing (swap stays set, so cleanup() retries).
let orphan = null;
function keepOrphan(old) { if (!orphan) orphan = { old, dir: tmpDir ?? path.dirname(old) }; tmpDir = null; }
function rollbackSwap() {
  if (!swap) return true;
  const { old } = swap;
  if (!fs.existsSync(old)) {
    swap = null;
    if (fs.existsSync(PNG)) return true;
    console.error(`!!! HRN-1: png/ is MISSING and ${old} is gone. Recover from git: git -C ${q(OUT)} restore -- png manifest.json && git -C ${q(OUT)} clean -fd -- png`);
    throw new Error("png/ is missing");
  }
  if (fs.existsSync(PNG)) {
    // Something is at png/ already: never overwrite it and never delete the old tree.
    keepOrphan(old); swap = null;
    console.error(recoveryBanner(old, orphan.dir));
    return false;
  }
  const notes = [];
  const steps = [
    ["rename", () => fs.renameSync(old, PNG)],
    ["copy", () => {
      try { fs.cpSync(old, PNG, { recursive: true }); }
      // png/ did not exist before this step, so anything there is our partial copy; old is still complete.
      catch (e) { try { fs.rmSync(PNG, { recursive: true, force: true }); } catch {} throw e; }
      try { fs.rmSync(old, { recursive: true, force: true }); } catch (e) { notes.push(`removing ${old} after the copy failed: ${e.message}`); }
    }],
    ["rename retry", () => fs.renameSync(old, PNG)],
  ];
  let ok = false;
  for (const [name, step] of steps) {
    try { step(); ok = true; break; } catch (e) { notes.push(`${name} of ${old} to png/ failed: ${e.message}`); }
  }
  if (!ok) {
    if (!orphan) { keepOrphan(old); console.error(recoveryBanner(old, orphan.dir)); }
    else { tmpDir = null; console.error("!!! HRN-1: png/ is still MISSING; see the recovery banner above"); }
    for (const n of notes) console.error("  " + n);
    throw new Error("png/ could not be restored");
  }
  swap = null;
  for (const n of notes) console.error(n);
  if (orphan) {
    console.error(`png/ restored on retry; the MISSING banner above no longer applies`);
    // The orphan dir is this run's own temp dir; remove it only once png.old has been consumed.
    if (!fs.existsSync(orphan.old)) fs.rmSync(orphan.dir, { recursive: true, force: true });
    orphan = null;
  } else if (notes.length) console.error("png/ restored");
  return true;
}
// Remove only this run's temp dir and manifest temp file. If png/ could not be restored, rollbackSwap has
// printed the banner and cleared tmpDir, so the temp dir holding the previous png/ is kept.
function cleanup() {
  try { rollbackSwap(); } catch {}
  if (manifestTmp) { fs.rmSync(manifestTmp, { force: true }); manifestTmp = null; }
  if (tmpDir) { fs.rmSync(tmpDir, { recursive: true, force: true }); tmpDir = null; }
}

// Signals: clean up and exit 130/143, never commit anything. The commit (both swap renames, or the filtered
// per-file moves, plus the manifest rename) is synchronous, so a signal is only handled before it starts or
// after it finished (the end of the script yields to the event loop so a signal queued during the commit is
// handled, and the finished commit is kept); rollbackSwap in cleanup() is a second guard that png/ is never left
// missing. process.on, not once: a second Ctrl-C must hit this no-op, not Node's default exit that skips cleanup.
for (const [sig, exitCode] of [["SIGINT", 130], ["SIGTERM", 143]]) process.on(sig, async () => {
  if (stopping) return;
  stopping = true; stopCode = exitCode;
  try {
    console.error(`${sig}: stopping, removing this run's temp files`);
    const b = browser, s = server; browser = null; server = null;
    // Close the browser first, so no in-flight capture can write into the temp dir after it is removed.
    if (b) await Promise.race([b.close().catch(() => {}), new Promise((r) => setTimeout(r, 5000))]);
    if (s) s.close();
    cleanup();
  } finally { process.exit(exitCode); }
});

async function main() {
  server = http.createServer((req, res) => {
    let rel;
    try { rel = decodeURIComponent(new URL(req.url, "http://x").pathname); } catch { res.statusCode = 400; return res.end(); }
    // Resolve after decoding: %2e%2e/ survives URL normalisation, so confine the result to dist/.
    const p = path.resolve(dist, "." + path.sep + rel);
    const inside = p === dist || p.startsWith(dist + path.sep);
    const f = inside && fs.existsSync(p) && fs.statSync(p).isFile() ? p : path.join(dist, "index.html");
    res.setHeader("content-type", types[path.extname(f)] ?? "application/octet-stream");
    fs.createReadStream(f).pipe(res);
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const base = `http://127.0.0.1:${server.address().port}/index.html`;

  browser = await chromium.launch({
    executablePath: chromePath,
    // Our SIGINT/SIGTERM handlers close the browser and clean up; Playwright's own would exit before that.
    handleSIGINT: false, handleSIGTERM: false,
    args: ["--font-render-hinting=none", "--disable-lcd-text", "--force-color-profile=srgb", "--disable-gpu", "--hide-scrollbars", "--disable-features=PaintHolding", "--force-device-scale-factor=" + DPR],
  });
  if (wantBrowser && browser.version() !== wantBrowser) {
    // No override: a different browser needs a deliberate rebaseline (README, "Browser").
    console.error(`browser ${browser.version()} does not match the manifest baseline ${wantBrowser} (${chromePath ?? "playwright default"}); set CHROME_PATH to a ${wantBrowser} chrome-headless-shell, or rebaseline as the README describes`);
    return 1;
  }
  const newPage = async (vp) => {
    const ctx = await browser.newContext({ viewport: vp, deviceScaleFactor: DPR, reducedMotion: "reduce", colorScheme: "dark", locale: "en-US", timezoneId: "UTC" });
    return ctx.newPage();
  };
  const meta = await (async () => { const p = await newPage({ width: 800, height: 600 }); await p.goto(base); await p.waitForFunction(() => window.__ready); const m = await p.evaluate(() => window.__meta); await p.context().close(); return m; })();

  const matches = (id) => !FILTER || FILTER.test(id);
  const selected = meta.scenes.filter((x) => matches(x.id));
  if (!selected.length) { console.error(`SCENES=${process.env.SCENES} matches no scene`); return 1; }

  // Every mode renders into a fresh temp dir. --verify compares and discards it; a render swaps it into ../png
  // only after every capture succeeded. Non-verify temp dirs sit in OUT (gitignored) so the final moves are
  // same-filesystem renames.
  if (stopping) return 1;
  tmpDir = fs.mkdtempSync(verify ? path.join(os.tmpdir(), "hrn1-") : path.join(OUT, ".hrn1-render-"));
  const outDir = path.join(tmpDir, "png");
  fs.mkdirSync(outDir);

  const jobs = [];
  for (const s of selected) for (const theme of THEMES) for (const state of s.states ?? ["default"]) jobs.push({ s, theme, state });

  const results = new Map();
  async function runJob(page, { s, theme, state }) {
    if (TEST_FAIL_SCENE && s.id === TEST_FAIL_SCENE) throw new Error(`HRN1_TEST_FAIL_SCENE=${TEST_FAIL_SCENE} (test-only forced failure)`);
    await page.setViewportSize(s.kind === "overlay" ? { width: s.viewport.w, height: s.viewport.h } : { width: 800, height: 600 });
    await page.goto(`${base}?scene=${encodeURIComponent(s.id)}&theme=${theme}`);
    await page.waitForFunction(() => window.__ready);
    await page.mouse.move(0, 0);
    for (const a of s.actions ?? []) {
      const loc = page.locator(a.selector).first();
      if (a.type === "click") await loc.click();
      else if (a.type === "hover") await loc.hover();
      else if (a.type === "contextmenu") await loc.click({ button: "right" });
    }
    const tsel = s.target ?? "#stage button, #stage a, #stage input, #stage textarea, #stage [role=switch], #stage [role=checkbox], #stage [role=slider], #stage [role=radio], #stage [role=tab]";
    const target = page.locator(tsel).first();
    if (state === "hover") await target.hover();
    else if (state === "focus") { await page.keyboard.press("Shift"); await target.focus(); }
    else if (state === "active") { await target.hover(); await page.mouse.down(); }
    const want = { hover: ":hover", active: ":hover", focus: ":focus" }[state];
    if (want) {
      const applied = await target.evaluate((el, q) => el.matches(q), want);
      if (!applied) throw new Error(`${state} not applied`);
    }
    await page.waitForTimeout(s.wait ?? 150);
    // Freeze SMIL (react-loading-icons Loader) at t=0; CSS freeze does not cover it.
    await page.evaluate(() => { document.querySelectorAll("svg").forEach((v) => { try { v.pauseAnimations(); v.setCurrentTime(0); } catch {} }); });
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
    const file = path.join(outDir, s.id, `${state}.${theme}.png`);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const buf = s.kind === "overlay" ? await page.screenshot({ animations: "disabled", caret: "hide" }) : await page.locator("#stage").screenshot({ animations: "disabled", caret: "hide" });
    fs.writeFileSync(file, buf);
    if (state === "active") await page.mouse.up();
    const dead = state === "default" && theme === "dark" ? await page.evaluate(() => window.__deadClasses()) : undefined;
    results.set(`${s.id}|${state}|${theme}`, { file: path.relative(outDir, file).split(path.sep).join("/"), sha256: crypto.createHash("sha256").update(buf).digest("hex"), bytes: buf.length, dead });
  }
  let next = 0;
  await Promise.all(Array.from({ length: WORKERS }, async () => {
    while (next < jobs.length && !stopping) {
      const j = jobs[next++];
      const key = `${j.s.id}|${j.state}|${j.theme}`;
      try {
        // Under load a hover/focus paint can lag; accept an image only once two consecutive captures agree.
        let prev = null;
        for (let attempt = 0; attempt < 8; attempt++) {
          // Fresh context per capture: page reuse leaks compositor/raster state between scenes.
          const page = await newPage({ width: 800, height: 600 });
          try { await runJob(page, j); } finally { await page.context().close(); }
          const h = results.get(key).sha256;
          if (h === prev) break;
          prev = h;
          if (attempt === 7) throw new Error("unstable capture");
        }
      } catch (e) {
        // A failed or unstable job must not leave an earlier attempt's result behind.
        results.delete(key);
        if (stopping) break; // the signal handler closed the browser; not a capture failure
        console.error(`FAIL ${j.s.id} ${j.state} ${j.theme}: ${String(e).split("\n")[0]}`); process.exitCode = 1;
        // Test-only: the forced failure also stops the queue, so a failed full run can be proven in seconds.
        if (TEST_FAIL_SCENE && j.s.id === TEST_FAIL_SCENE) next = jobs.length;
      }
    }
  }));
  if (stopping) return 1; // the signal handler owns the browser, the server and the exit
  const browserVersion = browser.version();
  await browser.close(); browser = null;
  server.close(); server = null;

  const rendered = selected.map((s) => {
    const files = {};
    let dead = [];
    for (const theme of THEMES) for (const state of s.states ?? ["default"]) {
      const r = results.get(`${s.id}|${state}|${theme}`);
      if (!r) continue;
      files[`${state}.${theme}`] = { path: `png/${r.file}`, sha256: r.sha256, bytes: r.bytes };
      if (r.dead) dead = r.dead;
    }
    const { states, width, pad, viewport, target, actions, wait, ...keep } = s;
    return { ...keep, kind: s.kind ?? "element", states: s.states ?? ["default"], themes: THEMES, dead_classes: dead.filter((c) => !MARKERS.has(c)), marker_classes: dead.filter((c) => MARKERS.has(c)), hrn3_flag: dead.some((c) => !MARKERS.has(c)), files };
  });

  if (verify) {
    // Expect only the baseline entries this run was asked to render (all of them without SCENES).
    const want = new Map(); for (const s of oldManifest.scenes) if (matches(s.id)) for (const [k, f] of Object.entries(s.files)) want.set(`${s.id}|${k}`, f.sha256);
    let ok = 0, bad = 0;
    for (const s of rendered) for (const [k, f] of Object.entries(s.files)) { if (want.get(`${s.id}|${k}`) === f.sha256) ok++; else { bad++; console.log("MISMATCH", s.id, k); } }
    const seen = new Set(rendered.flatMap((s) => Object.keys(s.files).map((k) => `${s.id}|${k}`)));
    const missing = [...want.keys()].filter((k) => !seen.has(k));
    for (const k of missing) console.log("MISSING", ...k.split("|"));
    console.log(`verify: ${ok} identical, ${bad} different, ${missing.length} missing of ${want.size}${FILTER ? ` (SCENES=${process.env.SCENES}, ${selected.length} scenes)` : ""}`);
    if (process.env.KEEP) { console.log("kept", tmpDir); tmpDir = null; }
    return bad || missing.length || process.exitCode ? 1 : 0;
  }

  // Any failed capture, full or filtered: ../png and ../manifest.json stay exactly as they were.
  if (process.exitCode) { console.error("render had failures; ../png and ../manifest.json left unchanged"); return 1; }

  // Partial run: merge into the existing manifest in its own order; entries outside SCENES are kept verbatim.
  // A scene new to the manifest is appended at the end.
  let scenes = rendered;
  if (FILTER) {
    const byId = new Map(rendered.map((s) => [s.id, s]));
    const oldIds = new Set(oldManifest.scenes.map((s) => s.id));
    scenes = oldManifest.scenes.flatMap((s) => (!matches(s.id) ? [s] : byId.has(s.id) ? [byId.get(s.id)] : []));
    for (const s of rendered) if (!oldIds.has(s.id)) scenes.push(s);
  }

  const covered = new Set(scenes.flatMap((s) => s.exports));
  const runtime = new Set(meta.exports);
  const rest = meta.exports.filter((e) => !USED.includes(e));
  const images = scenes.reduce((n, s) => n + Object.keys(s.files).length, 0);
  const pngs = scenes.reduce((n, s) => n + Object.values(s.files).reduce((m, f) => m + f.bytes, 0), 0);
  const manifest = {
    schema: 1,
    generated_by: "docs/native/ui-reference/primitives/generator/render.mjs",
    package: { "@spacedrive/primitives": "0.2.3", "@spacedrive/tokens": "0.2.3" },
    render: { dpr: DPR, themes: THEMES, browser: "chrome-headless-shell " + browserVersion, font: "Inter 400/500/600/700 (@fontsource/inter, bundled)", animations: "disabled (transition/animation none)", host_css: "mirrors apps/tauri/src/index.css (tailwindcss-radix, tailwindcss-animate, @headlessui/tailwindcss, @tailwindcss/forms)" },
    coverage: {
      used_exports: { total: USED.length, covered: USED.filter((e) => covered.has(e)), uncovered: USED.filter((e) => !covered.has(e)) },
      other_exports: { total: rest.length, covered: rest.filter((e) => covered.has(e)).length, non_visual: Object.keys(meta.nonVisual).filter((e) => !covered.has(e)), uncovered: rest.filter((e) => !covered.has(e) && !(e in meta.nonVisual)) },
      runtime_exports: runtime.size, scenes: scenes.length, images, png_bytes: pngs,
    },
    non_visual_exports: meta.nonVisual,
    scenes,
  };
  const json = JSON.stringify(manifest, null, 1) + "\n";

  // Commit. Everything from here to the manifest rename is synchronous, so a signal handler cannot run in between.
  if (stopping) return 1;
  stageManifest(json);
  if (FILTER) {
    // Clear only the matching scenes' own PNGs. Scene dirs nest (button/x/size-icon holds
    // button/x/size-icon/rounding-*), so never remove a scene dir recursively.
    const ids = new Set([...selected.map((x) => x.id), ...oldManifest.scenes.map((x) => x.id).filter(matches)]);
    for (const id of ids) {
      const dir = path.join(PNG, id);
      if (!fs.existsSync(dir)) continue;
      for (const f of fs.readdirSync(dir)) if (f.endsWith(".png") && fs.statSync(path.join(dir, f)).isFile()) fs.rmSync(path.join(dir, f));
    }
    for (const f of walk(outDir)) moveFile(f, path.join(PNG, path.relative(outDir, f)));
  } else {
    // Full run: swap the whole png/ dir. The old one moves into tmpDir and is removed with it once the new
    // one is in place; if the second rename fails, the old one is renamed back before the error propagates.
    const old = path.join(tmpDir, "png.old");
    if (fs.existsSync(PNG)) { fs.renameSync(PNG, old); swap = { old }; }
    try {
      if (TEST_FAIL_SWAP) throw new Error("HRN1_TEST_FAIL_SCENE=@swap (test-only forced failure of the png/ swap rename)");
      fs.renameSync(outDir, PNG);
    } catch (e) {
      // rollbackSwap tries rename, copy, rename. If all fail it has already printed the MISSING banner and
      // kept the temp dir holding png.old; swap stays set, so cleanup() in the finally retries once more.
      try { if (rollbackSwap()) console.error("png/ swap failed; the previous png/ was restored"); }
      catch (re) { console.error(`png/ swap failed; restoring the previous png/ failed (${re.message}), retrying restore`); }
      throw e;
    }
    swap = null;
  }
  commitManifest();
  console.log(JSON.stringify({ ...(FILTER ? { rendered_scenes: rendered.length, rendered_images: results.size } : {}), scenes: scenes.length, images, png_mb: (pngs / 1e6).toFixed(1), used_uncovered: manifest.coverage.used_exports.uncovered, other_uncovered: manifest.coverage.other_exports.uncovered, flagged: scenes.filter((s) => s.hrn3_flag).length }));
  return 0;
}

let code = 1;
try { code = await main(); }
catch (e) { if (!stopping) console.error(e); code = 1; }
finally {
  if (browser) await browser.close().catch(() => {});
  if (server) server.close();
  // Only this run's temp dir and manifest temp file; other hrn1-* dirs in $TMPDIR are left alone.
  cleanup();
}
// Yield once, so a signal that arrived during the synchronous commit runs its handler (exit 130/143) now
// instead of being lost behind process.exit(0). The finished commit is consistent and is kept.
await new Promise((r) => setTimeout(r, 0));
// After a signal the handler exits 130/143; this is only a fallback, and never exits 0 or overrides a stop.
if (stopping) { await new Promise((r) => setTimeout(r, 30000)); code = stopCode; }
process.exit(code);
