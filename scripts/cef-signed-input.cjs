"use strict";

// A new CMS timestamp would invalidate a whole component cache key, even
// when the signed code did not change. Use an explicitly selected release
// bundle only when its validated, full SHA-256 CodeDirectory matches the
// newly built arm64 code. Keep the fresh signature on any mismatch.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync, spawnSync } = require("node:child_process");

function identity(file) {
  execFileSync("/usr/bin/codesign", ["--verify", "--strict", "--all-architectures", file], { stdio: "pipe" });
  const result = spawnSync("/usr/bin/codesign", ["-d", "--verbose=4", file], { encoding: "utf8" });
  if (result.status !== 0) throw new Error("Cannot read a signed CEF input");
  const hash = /^CandidateCDHashFull sha256=([0-9a-f]{64})$/m.exec(result.stderr)?.[1];
  const team = /^TeamIdentifier=(.+)$/m.exec(result.stderr)?.[1];
  const arch = /^Format=.*\bthin \(arm64\)$/m.test(result.stderr);
  return arch && hash && team ? hash + ":" + team : null;
}

function reuseSignature(binary, relative) {
  const source = process.env.BODHI_CEF_PREVIOUS_APP;
  if (!source) return false;
  const old = path.join(source, "Contents", relative);
  if (!fs.existsSync(old)) return false;
  const base = fs.realpathSync(source);
  if (!fs.realpathSync(old).startsWith(base + path.sep) || !fs.lstatSync(old).isFile())
    throw new Error("Invalid previous CEF input");
  const expected = identity(binary);
  if (!expected || expected !== identity(old)) return false;
  fs.copyFileSync(old, binary);
  if (identity(binary) !== expected) throw new Error("Changed CEF signing input");
  return true;
}

module.exports = { reuseSignature };
