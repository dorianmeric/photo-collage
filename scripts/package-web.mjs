#!/usr/bin/env node
// Package the built browser editor into one zip that can be unzipped into a webroot.
//
// `npm run build` runs this after the Vite build, so `apps/web/ui/dist` and the archive next to it
// always describe the same build. The site files sit at the *root* of the zip (index.html first)
// and every asset URL is relative (`base: "./"` in the Vite config), so the same archive works at a
// domain root, under a subpath, or served by `collage-api`/nginx.

import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { zipSync } from "fflate";

const root = resolve(fileURLToPath(new URL("..", import.meta.url)));
const siteDir = join(root, "apps", "web", "ui", "dist");

function fail(message) {
  console.error(`error: ${message}`);
  process.exit(1);
}

if (!existsSync(join(siteDir, "index.html"))) {
  fail(
    `no web build at ${relative(root, siteDir)}; run \`npm run build:site\` (or \`npm run build\`) first`,
  );
}

/** The workspace version, so the archive is named after the release it belongs to. */
function workspaceVersion() {
  const manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
  const section = manifest
    .split(/^\[/m)
    .find((chunk) => chunk.startsWith("workspace.package]"));
  const fromCargo = section?.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
  if (fromCargo) return fromCargo;
  // Fallback for a checkout that moved the version somewhere else.
  return JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
}

/** Every file under `dir`, keyed by its zip entry name (`assets/index.js`, `index.html`, …). */
function collect(dir) {
  const files = {};
  const walk = (current) => {
    for (const name of readdirSync(current).sort()) {
      const full = join(current, name);
      const stats = statSync(full);
      if (stats.isDirectory()) {
        walk(full);
      } else if (stats.isFile()) {
        const entry = relative(siteDir, full).split(sep).join("/");
        files[entry] = new Uint8Array(readFileSync(full));
      }
    }
  };
  walk(dir);
  return files;
}

const files = collect(siteDir);
const entries = Object.keys(files);
if (entries.length === 0) {
  fail(`the web build at ${relative(root, siteDir)} is empty`);
}

// A deployment without the wasm module or the bundle "works" as a blank page, so refuse to ship it.
const hasExtension = (extension) => entries.some((entry) => entry.endsWith(extension));
for (const [extension, what] of [
  [".html", "index.html"],
  [".js", "the JavaScript bundle"],
  [".wasm", "the WebAssembly module"],
]) {
  if (!hasExtension(extension)) {
    fail(`the web build has no ${what} (*${extension}); rebuild with \`npm run build:site\``);
  }
}

const version = workspaceVersion();
const target = join(root, "apps", "web", "ui", `photo-collage-web-${version}.zip`);
const archive = zipSync(files, { level: 9 });
writeFileSync(target, archive);

console.log(
  `packaged ${entries.length} file(s), ${(archive.length / 1024).toFixed(0)} KB → ${relative(root, target)}`,
);
console.log("unzip it into a webroot (nginx, Apache, S3, GitHub Pages…) and open index.html");
