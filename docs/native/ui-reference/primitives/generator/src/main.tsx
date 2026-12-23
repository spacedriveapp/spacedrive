import "@fontsource/inter/400.css";
import "@fontsource/inter/500.css";
import "@fontsource/inter/600.css";
import "@fontsource/inter/700.css";
import "./index.css";
import React from "react";
import { createRoot } from "react-dom/client";
import * as P from "@spacedrive/primitives";
import { scenes, nonVisual } from "./scenes";

const q = new URLSearchParams(location.search);
const w = window as any;
w.__meta = {
  exports: Object.keys(P).sort(),
  nonVisual,
  scenes: scenes.map(({ node, ...m }) => m),
};

// Class tokens in the live DOM that no stylesheet rule mentions: dead Tailwind classes
// (palette wiped by tokens, v3-only utilities, host-only classes, ...). Reported, never fixed.
w.__deadClasses = () => {
  const sel: string[] = [];
  const walk = (rules: any) => { for (const r of rules) { if (r.selectorText) sel.push(r.selectorText); if (r.cssRules) walk(r.cssRules); } };
  for (const ss of Array.from(document.styleSheets)) { try { walk(ss.cssRules); } catch { /* cross-origin */ } }
  const css = sel.join("\n");
  const seen = new Set<string>();
  document.body.querySelectorAll("*").forEach((el) => el.classList.forEach((c) => seen.add(c)));
  const dead: string[] = [];
  for (const c of seen) {
    if (c === "group" || c === "peer" || c.startsWith("group/") || c.startsWith("peer/")) continue;
    const esc = CSS.escape(c).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    if (!new RegExp("\\." + esc + "(?![\\w\\\\-])").test(css)) dead.push(c);
  }
  return dead.sort();
};

const scene = scenes.find((s) => s.id === q.get("scene"));
if (scene) {
  const root = document.documentElement;
  root.className = q.get("theme") === "light" ? "light" : "dark";
  const pad = scene.pad ?? "16px";
  const Stage = () => {
    React.useEffect(() => {
      Promise.all(["400", "500", "600", "700"].map((wt) => document.fonts.load(`${wt} 14px Inter`)))
        .then(() => document.fonts.ready)
        .then(() => requestAnimationFrame(() => requestAnimationFrame(() => { w.__ready = true; })));
    }, []);
    return (
      <div id="stage" style={{ display: "inline-block", padding: pad, boxSizing: "border-box", position: "relative" }}>
        <div style={scene.width ? { width: scene.width } : undefined}>{scene.node()}</div>
      </div>
    );
  };
  createRoot(document.getElementById("app")!).render(<Stage />);
} else {
  w.__ready = true;
}
