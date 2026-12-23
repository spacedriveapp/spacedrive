// HRN-1 render driver. Usage:
//   node render.mjs            build page, render every scene x state x theme into ../png, write ../manifest.json
//   node render.mjs --verify   re-render into a temp dir and compare sha256 against ../manifest.json
import { chromium } from "playwright-core";
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import { execSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.resolve(here, "..");
const verify = process.argv.includes("--verify");
const DPR = 2, THEMES = ["dark", "light"], WORKERS = Number(process.env.WORKERS ?? 1);
const FILTER = process.env.SCENES ? new RegExp(process.env.SCENES) : null;

// The 32 @spacedrive/primitives exports packages/interface imports (research 11, App. B section 9).
const USED = ["Button", "CircleButton", "Popover", "Input", "Dialog", "SelectOption", "Switch", "DropdownMenu", "Label", "Select", "Tooltip", "SelectPill", "OptionListItem", "OptionList", "ShinyButton", "Dialogs", "CircleButtonGroup", "SearchBar", "Toaster", "TooltipProvider", "PasswordInput", "ProgressBar", "RadixCheckbox", "Slider", "TabBarItem", "ToggleGroup", "toast", "dialogManager", "useDialog", "UseDialogProps", "usePopover", "TabBar"];
// Class names that are styling hooks / markers by design, not Tailwind utilities.
const MARKERS = new Set(["form-check-input", "noise", "with-rounded-2px-border-images", "TooltipContent", "progress-stroke", "indeterminate-progress-bar", "indeterminate-progress-bar__progress", "cool-shadow", "checkerboard"]);

const chromePath = (() => {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const base = path.join(os.homedir(), "Library/Caches/ms-playwright");
  const found = fs.existsSync(base) ? execSync(`find ${base} -name chrome-headless-shell -type f | sort | tail -1`).toString().trim() : "";
  return found || undefined;
})();

if (!fs.existsSync(path.join(here, "dist/index.html")) || !verify) execSync("npx vite build", { cwd: here, stdio: "ignore" });

const dist = path.join(here, "dist");
const server = http.createServer((req, res) => {
  const p = path.join(dist, decodeURIComponent(new URL(req.url, "http://x").pathname));
  const f = fs.existsSync(p) && fs.statSync(p).isFile() ? p : path.join(dist, "index.html");
  const ext = path.extname(f);
  res.setHeader("content-type", { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".woff": "font/woff" }[ext] ?? "application/octet-stream");
  fs.createReadStream(f).pipe(res);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}/index.html`;

const browser = await chromium.launch({
  executablePath: chromePath,
  args: ["--font-render-hinting=none", "--disable-lcd-text", "--force-color-profile=srgb", "--disable-gpu", "--hide-scrollbars", "--disable-features=PaintHolding", "--force-device-scale-factor=" + DPR],
});
const newPage = async (vp) => {
  const ctx = await browser.newContext({ viewport: vp, deviceScaleFactor: DPR, reducedMotion: "reduce", colorScheme: "dark", locale: "en-US", timezoneId: "UTC" });
  return ctx.newPage();
};
const meta = await (async () => { const p = await newPage({ width: 800, height: 600 }); await p.goto(base); await p.waitForFunction(() => window.__ready); const m = await p.evaluate(() => window.__meta); await p.context().close(); return m; })();

const outDir = verify ? fs.mkdtempSync(path.join(os.tmpdir(), "hrn1-")) : path.join(OUT, "png");
if (!verify) fs.rmSync(outDir, { recursive: true, force: true });

const jobs = [];
for (const s of meta.scenes.filter((x) => !FILTER || FILTER.test(x.id))) for (const theme of THEMES) for (const state of s.states ?? ["default"]) jobs.push({ s, theme, state });

const results = new Map();
async function runJob(page, { s, theme, state }) {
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
  results.set(`${s.id}|${state}|${theme}`, { file: path.relative(outDir, file), sha256: crypto.createHash("sha256").update(buf).digest("hex"), bytes: buf.length, dead });
}
let next = 0;
await Promise.all(Array.from({ length: WORKERS }, async () => {
  while (next < jobs.length) {
    const j = jobs[next++];
    try {
      // Under load a hover/focus paint can lag; accept an image only once two consecutive captures agree.
      const key = `${j.s.id}|${j.state}|${j.theme}`;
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
    } catch (e) { console.error(`FAIL ${j.s.id} ${j.state} ${j.theme}: ${String(e).split("\n")[0]}`); process.exitCode = 1; }
  }
}));
await browser.close(); server.close();

const scenes = meta.scenes.map((s) => {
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
  const old = JSON.parse(fs.readFileSync(path.join(OUT, "manifest.json"), "utf8"));
  const want = new Map(); for (const s of old.scenes) for (const [k, f] of Object.entries(s.files)) want.set(`${s.id}|${k}`, f.sha256);
  let ok = 0, bad = 0;
  for (const s of scenes) for (const [k, f] of Object.entries(s.files)) { if (want.get(`${s.id}|${k}`) === f.sha256) ok++; else { bad++; console.log("MISMATCH", s.id, k); } }
  const missing = [...want.keys()].length - ok - bad;
  console.log(`verify: ${ok} identical, ${bad} different, ${missing} missing of ${want.size}`);
  if (process.env.KEEP) console.log("kept", outDir); else fs.rmSync(outDir, { recursive: true, force: true });
  process.exit(bad || missing || process.exitCode ? 1 : 0);
}

const covered = new Set(scenes.flatMap((s) => s.exports));
const runtime = new Set(meta.exports);
const rest = meta.exports.filter((e) => !USED.includes(e));
const pngs = Object.values(Object.fromEntries(results)).reduce((n, r) => n + r.bytes, 0);
const manifest = {
  schema: 1,
  generated_by: "docs/native/ui-reference/primitives/generator/render.mjs",
  package: { "@spacedrive/primitives": "0.2.3", "@spacedrive/tokens": "0.2.3" },
  render: { dpr: DPR, themes: THEMES, browser: "chrome-headless-shell " + browser.version(), font: "Inter 400/500/600/700 (@fontsource/inter, bundled)", animations: "disabled (transition/animation none)", host_css: "mirrors apps/tauri/src/index.css (tailwindcss-radix, tailwindcss-animate, @headlessui/tailwindcss, @tailwindcss/forms)" },
  coverage: {
    used_exports: { total: USED.length, covered: USED.filter((e) => covered.has(e)), uncovered: USED.filter((e) => !covered.has(e)) },
    other_exports: { total: rest.length, covered: rest.filter((e) => covered.has(e)).length, non_visual: Object.keys(meta.nonVisual).filter((e) => !covered.has(e)), uncovered: rest.filter((e) => !covered.has(e) && !(e in meta.nonVisual)) },
    runtime_exports: runtime.size, scenes: scenes.length, images: results.size, png_bytes: pngs,
  },
  non_visual_exports: meta.nonVisual,
  scenes,
};
fs.writeFileSync(path.join(OUT, "manifest.json"), JSON.stringify(manifest, null, 1) + "\n");
console.log(JSON.stringify({ scenes: scenes.length, images: results.size, png_mb: (pngs / 1e6).toFixed(1), used_uncovered: manifest.coverage.used_exports.uncovered, other_uncovered: manifest.coverage.other_exports.uncovered, flagged: scenes.filter((s) => s.hrn3_flag).length }));
