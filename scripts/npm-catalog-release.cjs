"use strict";

const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const { MAX_CATALOG_BYTES, validateCatalog } = require("./component-catalog.cjs");

const REPOSITORY = "bigduu/Bodhi-AI";
const PACKAGE = "@bigduu/bodhi-stable-catalog";
const FILES = ["bamboo-v1.json", "channel-v1.json", "lotus-v1.json"];
const SHA = /^[0-9a-f]{40}$/;
const ARCHIVE_VERSION = /^1\.0\.[1-9]\d*$/;

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const integrity = (bytes) => "sha512-" + createHash("sha512").update(bytes).digest("base64");

function git(...args) {
  return execFileSync("git", args, { timeout: 60_000, stdio: ["ignore", "pipe", "inherit"] });
}

function protectedCatalogHead() {
  const branch = JSON.parse(execFileSync("gh", ["api", "--hostname", "github.com",
    "repos/" + REPOSITORY + "/branches/components-stable"], { encoding: "utf8", timeout: 30_000 }));
  assert.equal(branch.name, "components-stable");
  assert.equal(branch.protected, true, "The stable catalog branch must be protected");
  assert.match(branch.commit.sha, SHA);
  return branch.commit.sha;
}

function packSnapshot(source, output) {
  assert.match(source, SHA);
  const revision = Number(git("rev-list", "--first-parent", "--count", source).toString().trim());
  assert.ok(Number.isSafeInteger(revision) && revision > 0);
  const version = "1.0." + revision;
  fs.mkdirSync(output);
  const directory = path.join(output, "package");
  fs.mkdirSync(directory);
  for (const filename of FILES) {
    const bytes = git("show", source + ":" + filename);
    assert.ok(bytes.length > 0 && bytes.length <= MAX_CATALOG_BYTES);
    const catalog = JSON.parse(bytes);
    if (filename === "channel-v1.json") {
      assert.equal(catalog.schemaVersion, 1);
      assert.equal(catalog.shellProtocol, 1);
      assert.ok(catalog.combinations.some((pair) => pair.bootstrap), "Missing the reviewed bootstrap pair");
    } else {
      validateCatalog(filename.split("-")[0], catalog);
    }
    fs.writeFileSync(path.join(directory, filename), bytes);
  }
  fs.writeFileSync(path.join(directory, "package.json"), JSON.stringify({
    name: PACKAGE,
    version,
    description: "Bodhi stable component catalogs",
    license: "MIT",
    files: FILES,
    bodhiCatalogSource: source,
    repository: { type: "git", url: "git+https://github.com/" + REPOSITORY + ".git" },
    publishConfig: { access: "public", registry: "https://registry.npmjs.org" },
  }, null, 2) + "\n");
  const [packed] = JSON.parse(execFileSync("npm", ["pack", path.resolve(directory), "--pack-destination",
    path.resolve(output), "--json", "--ignore-scripts"], { timeout: 60_000 }));
  const filename = "bigduu-bodhi-stable-catalog-" + version + ".tgz";
  assert.equal(packed.name, PACKAGE);
  assert.equal(packed.filename, filename);
  assert.equal(packed.version, version);
  assert.deepEqual(packed.files.map((entry) => entry.path).sort(), [...FILES, "package.json"].sort());
  const archive = fs.readFileSync(path.join(output, filename));
  assert.equal(integrity(archive), packed.integrity);
  const receipt = { source, version, filename, sha256: sha256(archive), integrity: packed.integrity };
  const bytes = Buffer.from(JSON.stringify(receipt) + "\n");
  fs.writeFileSync(path.join(output, "receipt.json"), bytes);
  return { receipt, receiptSha256: sha256(bytes) };
}

function readPrepared(directory, digest) {
  const bytes = fs.readFileSync(path.join(directory, "receipt.json"));
  assert.equal(sha256(bytes), digest, "The retained catalog receipt changed");
  const receipt = JSON.parse(bytes);
  assert.match(receipt.source, SHA);
  assert.match(receipt.version, ARCHIVE_VERSION);
  assert.equal(receipt.filename, "bigduu-bodhi-stable-catalog-" + receipt.version + ".tgz");
  const file = path.join(directory, receipt.filename);
  const archive = fs.readFileSync(file);
  assert.equal(sha256(archive), receipt.sha256, "The retained catalog archive changed");
  assert.equal(integrity(archive), receipt.integrity);
  return { receipt, file };
}

async function registryVersion(version, allowAbsent = false) {
  const url = "https://registry.npmjs.org/@bigduu%2fbodhi-stable-catalog/" + version;
  const result = await fetch(url, { redirect: "error", signal: AbortSignal.timeout(10_000) });
  if (allowAbsent && result.status === 404) return null;
  assert.equal(result.status, 200, "Unexpected catalog registry status for " + version);
  return result.json();
}

function assertPublished(metadata, receipt) {
  assert.equal(metadata.name, PACKAGE);
  assert.equal(metadata.version, receipt.version);
  assert.equal(metadata.dist.integrity, receipt.integrity);
  assert.equal(metadata.bodhiCatalogSource, receipt.source);
}

function requireCurrent(source, getHead = protectedCatalogHead) {
  assert.equal(getHead(), source, "The catalog branch advanced. Prepare its new reviewed snapshot.");
}

async function publishPrepared(operation, directory, digest) {
  const { receipt, file } = readPrepared(directory, digest);
  requireCurrent(receipt.source);
  const existing = await registryVersion(receipt.version, true);
  if (existing) {
    assertPublished(existing, receipt);
    assertPublished(await registryVersion("latest"), receipt);
    console.log("Verified existing npm catalog " + receipt.version);
    return;
  }
  requireCurrent(receipt.source);
  const args = ["publish", file, "--ignore-scripts", "--access", "public", "--tag", "latest", "--fetch-retries=0"];
  if (operation === "stage") {
    execFileSync("npm", ["stage", ...args, "--json"], { stdio: "inherit", timeout: 120_000 });
    return;
  }
  const publish = spawnSync("npm", [...args, "--provenance"], { stdio: "inherit", timeout: 120_000 });
  if (publish.status !== 0) console.log("Checking the exact registry version after an uncertain upload");
  const deadline = Date.now() + 30 * 60_000;
  while (Date.now() < deadline) {
    let observed;
    try {
      observed = await registryVersion("latest");
    } catch (error) {
      console.error(error.message);
    }
    if (observed && observed.version === receipt.version) {
      assertPublished(observed, receipt);
      console.log("Verified npm catalog " + receipt.version);
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 15_000));
  }
  throw new Error("npm did not confirm the exact published catalog within 30 minutes");
}

async function main() {
  const [operation, directory, digest] = process.argv.slice(2);
  assert.ok(["prepare", "stage", "publish"].includes(operation));
  assert.ok(directory);
  if (operation !== "prepare") {
    await publishPrepared(operation, directory, digest);
    return;
  }
  const source = protectedCatalogHead();
  if (process.env.BODHI_EXPECTED_CATALOG) {
    requireCurrent(process.env.BODHI_EXPECTED_CATALOG, () => source);
  }
  git("fetch", "--no-tags", "origin", "refs/heads/components-stable");
  assert.equal(git("rev-parse", "FETCH_HEAD").toString().trim(), source);
  const { receipt, receiptSha256 } = packSnapshot(source, directory);
  fs.appendFileSync(process.env.GITHUB_OUTPUT, "receipt_sha256=" + receiptSha256 + "\n");
  console.log("Packed Bodhi npm catalogs " + receipt.version + " from " + source);
}

if (require.main === module) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}

module.exports = { packSnapshot, readPrepared, registryVersion, requireCurrent };
