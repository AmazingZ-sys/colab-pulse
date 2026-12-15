#!/usr/bin/env node
/**
 * ColabPulse Version Manager
 * Syncs version across package.json, src-tauri/tauri.conf.json, src-tauri/Cargo.toml,
 * and inserts a dated release heading into CHANGELOG.md.
 *
 * Usage:
 *   pnpm version:bump patch
 *   pnpm version:bump minor
 *   pnpm version:bump major
 *   pnpm version:bump 1.2.0
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const pkgPath = path.join(root, "package.json");
const tauriConfPath = path.join(root, "src-tauri", "tauri.conf.json");
const cargoTomlPath = path.join(root, "src-tauri", "Cargo.toml");
const changelogPath = path.join(root, "CHANGELOG.md");

const arg = process.argv[2];
if (!arg) {
  console.error("Usage: node scripts/bump-version.mjs <patch|minor|major|X.Y.Z[-pre]>");
  process.exit(1);
}

const pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8"));
const current = pkg.version;

function computeNext(cur, input) {
  const m = cur.match(/^(\d+)\.(\d+)\.(\d+)/);
  if (!m) throw new Error(`Invalid current version: ${cur}`);
  let [major, minor, patch] = [Number(m[1]), Number(m[2]), Number(m[3])];
  if (input === "patch") return `${major}.${minor}.${patch + 1}`;
  if (input === "minor") return `${major}.${minor + 1}.0`;
  if (input === "major") return `${major + 1}.0.0`;
  const clean = input.replace(/^v/i, "");
  if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(clean)) {
    throw new Error(`Invalid semver target: ${input}`);
  }
  return clean;
}

const nextVersion = computeNext(current, arg);

// 1. package.json
pkg.version = nextVersion;
fs.writeFileSync(pkgPath, JSON.stringify(pkg, null, 2) + "\n", "utf8");

// 2. src-tauri/tauri.conf.json
const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, "utf8"));
tauriConf.version = nextVersion;
fs.writeFileSync(tauriConfPath, JSON.stringify(tauriConf, null, 2) + "\n", "utf8");

// 3. src-tauri/Cargo.toml (replace first package version only)
const cargoRaw = fs.readFileSync(cargoTomlPath, "utf8");
const cargoUpdated = cargoRaw.replace(
  /(\[package\][\s\S]*?\nversion\s*=\s*")([^"]+)(")/,
  `$1${nextVersion}$3`
);
if (cargoUpdated === cargoRaw && current !== nextVersion) {
  throw new Error("Failed to update version in src-tauri/Cargo.toml");
}
fs.writeFileSync(cargoTomlPath, cargoUpdated, "utf8");

// 3b. src-tauri/Cargo.lock (keep --locked CI builds in sync offline)
const cargoLockPath = path.join(root, "src-tauri", "Cargo.lock");
if (fs.existsSync(cargoLockPath)) {
  const lockRaw = fs.readFileSync(cargoLockPath, "utf8");
  const lockUpdated = lockRaw.replace(
    /(\[\[package\]\]\nname = "colab-pulse"\nversion = ")([^"]+)(")/,
    `$1${nextVersion}$3`
  );
  if (lockUpdated !== lockRaw) {
    fs.writeFileSync(cargoLockPath, lockUpdated, "utf8");
  }
}

// 4. CHANGELOG.md
const today = new Date().toISOString().slice(0, 10);
if (fs.existsSync(changelogPath)) {
  const cl = fs.readFileSync(changelogPath, "utf8");
  if (!cl.includes(`## [v${nextVersion}]`)) {
    const marker = "## [Unreleased]";
    const section = `\n\n## [v${nextVersion}] - ${today}\n\n- 请在此补充本版本变更说明\n`;
    const nextCl = cl.includes(marker)
      ? cl.replace(marker, `${marker}${section}`)
      : `# Changelog\n${section}\n${cl}`;
    fs.writeFileSync(changelogPath, nextCl, "utf8");
  }
}

console.log(`Updated ColabPulse version: ${current} -> ${nextVersion}`);
console.log("Synced files:");
console.log("  - package.json");
console.log("  - src-tauri/tauri.conf.json");
console.log("  - src-tauri/Cargo.toml");
console.log("  - CHANGELOG.md");
console.log("\nNext steps to publish a 3-platform Release via GitHub Actions:");
console.log(`  1. git add -A && git commit -m "chore(release): v${nextVersion}"`);
console.log("  2. git push origin main");
console.log(
  `  3. 在 GitHub Releases 页面点击 "Draft a new release"，填写 Tag "v${nextVersion}" 并点击 "Publish release"（发布 Release 后自动触发 macOS / Windows / Linux 三端打包并上传安装包）`
);
