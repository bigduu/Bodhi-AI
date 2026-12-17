"use strict";

const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const { reuseSignature } = require("./cef-signed-input.cjs");

test("previous signed CEF input must verify and match the freshly built arm64 image", {
  skip: process.platform !== "darwin" || process.arch !== "arm64",
}, t => {
  const app = fs.mkdtempSync(path.join(os.tmpdir(), "cef-signed-input-"));
  const prior = process.env.BODHI_CEF_PREVIOUS_APP;
  t.after(() => {
    if (prior === undefined) delete process.env.BODHI_CEF_PREVIOUS_APP;
    else process.env.BODHI_CEF_PREVIOUS_APP = prior;
    fs.rmSync(app, { recursive: true, force: true });
  });
  process.env.BODHI_CEF_PREVIOUS_APP = app;
  const target = path.join(app, "new");
  const old = path.join(app, "Contents", "old");
  fs.mkdirSync(path.dirname(old));
  execFileSync("/usr/bin/clang", ["-arch", "arm64", "-x", "c", "-", "-o", target],
    { input: "int main(void){return 0;}" });
  assert.equal(reuseSignature(target, "old"), false);
  fs.copyFileSync(target, old);
  assert.equal(reuseSignature(target, "old"), true);
  execFileSync("/usr/bin/codesign", ["--force", "--sign", "-", "--identifier", "other.test", old], { stdio: "pipe" });
  assert.equal(reuseSignature(target, "old"), false);
  fs.writeFileSync(old, "damaged");
  assert.throws(() => reuseSignature(target, "old"));
});
