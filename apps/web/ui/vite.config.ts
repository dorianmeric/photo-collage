import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

/**
 * Static build of the browser editor.
 *
 * `base: "./"` keeps every asset URL relative, so the output works at a domain root, under a
 * subpath (GitHub Pages) and from `collage-api`'s `COLLAGE_STATIC_DIR` without rebuilding.
 *
 * Vite detects the npm workspace root from the root `package.json`, which is what lets the dev
 * server read `packages/ui` (a sibling workspace package) without extra `fs.allow` entries.
 */
export default defineConfig({
  base: "./",
  plugins: [react()],
  build: {
    target: "esnext",
  },
});
