import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig({
  base: "./",
  plugins: [react(), tailwindcss()],
  // Empty inline PostCSS config: stop Vite walking up to docs/postcss.config.mjs.
  css: { postcss: {} },
  build: { outDir: "dist", emptyOutDir: true, sourcemap: false, cssMinify: false },
});
