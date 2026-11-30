"use strict";

const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { seedCatalog } = require("./component-catalog.cjs");
const { requireCurrent } = require("./npm-catalog-release.cjs");

test("the npm catalog preserves each reviewed JSON file byte for byte", (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-npm-catalog-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const run = (command, args) => execFileSync(command, args, { cwd: dir, stdio: ["ignore", "pipe", "pipe"] });
  const file = path.join(__dirname, "../src-tauri/src/component_channel/fixture/channel-v1.json");
  const legacy = JSON.parse(fs.readFileSync(file));
  const bootstrap = legacy.combinations.find(({ bootstrap }) => bootstrap);
  for (const native of bootstrap.bamboo.artifacts) {
    native.browserRuntime = {
      assetName: "bamboo-browser-runtime-v1-" + native.target + ".tar.gz",
      archive: { sha256: "1".repeat(64), sizeBytes: 12 },
      receiptSha256: "2".repeat(64),
    };
  }
  const files = {
    "channel-v1.json": fs.readFileSync(file),
    "bamboo-v1.json": Buffer.from(JSON.stringify(seedCatalog("bamboo", legacy, bootstrap.sequence), null, 2) + "\n"),
    "lotus-v1.json": Buffer.from(JSON.stringify(seedCatalog("lotus", legacy, bootstrap.sequence)) + "\n"),
  };
  run("git", ["init", "-q"]);
  for (const [name, bytes] of Object.entries(files)) fs.writeFileSync(path.join(dir, name), bytes);
  run("git", ["add", "--", ...Object.keys(files)]);
  run("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "-c", "commit.gpgsign=false", "commit", "-m", "Catalog fixture"]);
  const source = run("git", ["rev-parse", "HEAD"]).toString().trim();
  const module = path.join(__dirname, "npm-catalog-release.cjs");
  const assembled = JSON.parse(run(process.execPath, ["-e", [
    'const {packSnapshot} = require(process.argv[1]);',
    'console.log(JSON.stringify(packSnapshot(process.argv[2], "archive")));',
  ].join(" "), module, source]));
  const { receipt, receiptSha256 } = assembled;
  assert.equal(receipt.version, "1.0.1");
  assert.equal(receipt.source, source);
  for (const [name, bytes] of Object.entries(files)) {
    assert.deepEqual(run("tar", ["-xOf", "archive/" + receipt.filename, "package/" + name]), bytes);
  }
  const prepared = [
    'const {readPrepared} = require(process.argv[1]);',
    'readPrepared("archive", process.argv[2]);',
  ].join(" ");
  run(process.execPath, ["-e", prepared, module, receiptSha256]);
  fs.appendFileSync(path.join(dir, "archive", receipt.filename), "tampered");
  assert.throws(() => run(process.execPath, ["-e", prepared, module, receiptSha256]), /archive changed/);
});

test("publication requires the same current protected catalog snapshot", () => {
  const expected = "1".repeat(40);
  requireCurrent(expected, () => expected);
  assert.throws(() => requireCurrent(expected, () => "2".repeat(40)), /branch advanced/);
});

test("catalog publication isolates signing credentials from archive preparation", () => {
  const workflow = fs.readFileSync(path.join(__dirname, "../.github/workflows/prepare-components.yml"), "utf8");
  const catalog = workflow.split("\n  prepare_npm_catalog:\n")[1];
  const [prepare, registry] = catalog.split("\n  stage_npm_catalog:\n");
  const [stage, publish] = registry.split("\n  publish_npm_catalog:\n");
  assert.match(prepare, /refs\/heads\/dev' && github\.ref_protected/);
  assert.match(prepare, /Retain the original catalog archive/);
  assert.doesNotMatch(prepare, /secrets\.|id-token:/);
  assert.match(stage, /BODHI_NPM_STAGE_TOKEN/);
  assert.doesNotMatch(stage, /id-token:/);
  assert.match(publish, /id-token: write/);
  assert.doesNotMatch(publish, /secrets\.|NODE_AUTH_TOKEN/);
});
