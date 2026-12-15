#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import os from "node:os";

const checks = [
  ["Node.js", "node", ["--version"]],
  ["pnpm", "pnpm", ["--version"]],
  ["Rust", "rustc", ["--version"]],
  ["Cargo", "cargo", ["--version"]],
  ["Colab CLI", "colab", ["version"]],
  ["OpenSSH", "ssh", ["-V"]],
];

console.log(`ColabPulse Environment Check (${os.platform()} / ${os.arch()})\n`);
for (const [label, bin, args] of checks) {
  const res = spawnSync(bin, args, { encoding: "utf8" });
  const text = `${res.stdout || ""}${res.stderr || ""}`.trim().split("\n")[0];
  if (!res.error && text) {
    console.log(`  [OK]   ${label.padEnd(12)} ${text}`);
  } else {
    console.log(`  [MISS] ${label.padEnd(12)} not found in PATH`);
  }
}
