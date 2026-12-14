"use strict";

// This controller can request the existing protected Dev publisher. It never publishes.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const { appendFileSync } = require("node:fs");
const { registryVersion } = require("./npm-catalog-release.cjs");

const REPO = "bigduu/Bodhi-AI";
const SHA = /^[0-9a-f]{40}$/;
const STABLE = "components-stable";

function github(path) {
  return JSON.parse(execFileSync("gh", ["api", "--hostname", "github.com", "repos/" + REPO + "/" + path],
    { encoding: "utf8", timeout: 30_000, maxBuffer: 16 * 1024 * 1024 }));
}

function protectedHead(api, name) {
  const branch = api("branches/" + name);
  assert.equal(branch.name, name);
  assert.equal(branch.protected, true, "Expected a protected " + name + " branch");
  assert.match(branch.commit.sha, SHA);
  return branch.commit.sha;
}

function receiptSource(artifact) {
  const limit = 8 * 1024 * 1024;
  assert.ok(artifact.size_in_bytes > 0 && artifact.size_in_bytes <= limit);
  const archive = execFileSync("gh", ["api", "--hostname", "github.com",
    "repos/" + REPO + "/actions/artifacts/" + artifact.id + "/zip"],
  { timeout: 30_000, maxBuffer: limit });
  assert.equal(archive.length, artifact.size_in_bytes);
  assert.equal("sha256:" + createHash("sha256").update(archive).digest("hex"), artifact.digest);
  // Read only the bounded receipt. Never extract or run the archive contents.
  const bytes = execFileSync("python3", ["-I", "-c", [
    "import io, sys, zipfile",
    "with zipfile.ZipFile(io.BytesIO(sys.stdin.buffer.read())) as z:",
    "    [item] = [f for f in z.infolist() if f.filename == 'receipt.json']",
    "    if not 0 < item.file_size <= 4096: raise ValueError('Invalid receipt size')",
    "    sys.stdout.buffer.write(z.read(item))",
  ].join("\n")], { input: archive, timeout: 5000, maxBuffer: 4096 });
  return JSON.parse(bytes).source;
}

function manualSources(run, api = github, read = receiptSource) {
  assert.ok(Number.isSafeInteger(run.id) && run.id > 0);
  const { artifacts, total_count } = api("actions/runs/" + run.id + "/artifacts?per_page=100");
  assert.equal(artifacts.length, total_count);
  assert.ok(artifacts.length, "Inspect the manual publish run with no retained receipt: " + run.id);
  const seen = new Set();
  return artifacts.map((artifact) => {
    const attempt = Number(artifact.name.split("-").at(-1));
    assert.ok(Number.isSafeInteger(attempt) && attempt > 0 && attempt <= run.run_attempt && !seen.has(attempt));
    seen.add(attempt);
    assert.equal(artifact.name, "bodhi-npm-catalog-" + run.id + "-" + attempt);
    assert.equal(artifact.workflow_run.id, run.id);
    assert.equal(artifact.expired, false);
    assert.ok(Number.isSafeInteger(artifact.id) && artifact.id > 0);
    const source = read(artifact);
    assert.match(source, SHA);
    return source;
  });
}

function publicationRuns(api) {
  const maxAttempts = 3;
  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    const runs = [];
    const seenIds = new Set();
    let expectedTotal = null;
    let unstable = false;
    for (let page = 1; page <= 10; page++) {
      const result = api("actions/workflows/prepare-components.yml/runs?branch=dev&event=workflow_dispatch&per_page=100&page=" + page);
      if (expectedTotal === null) expectedTotal = result.total_count;
      else if (result.total_count !== expectedTotal) {
        unstable = true;
        break;
      }
      for (const item of result.workflow_runs) {
        if (item?.id !== undefined) {
          if (seenIds.has(item.id)) {
            unstable = true;
            break;
          }
          seenIds.add(item.id);
        }
        runs.push(item);
      }
      if (unstable) break;
      if (runs.length === expectedTotal) return runs;
      if (result.workflow_runs.length < 100) {
        unstable = true;
        break;
      }
    }
    if (!unstable) throw new Error("Inspect the truncated catalog publication history");
  }
  throw new Error("Incomplete catalog publication history");
}

async function plan(api = github, registry = registryVersion, receipts = manualSources) {
  const source = protectedHead(api, STABLE);
  const latest = await registry("latest", true);
  // The first npm version must go through the existing staged enrollment.
  assert.ok(latest, "No enrolled npm mirror. Complete the initial staged publication.");
  assert.equal(latest.name, "@bigduu/bodhi-stable-catalog");
  assert.match(latest.version, /^1\.0\.[1-9]\d*$/);
  assert.match(latest.bodhiCatalogSource, SHA);
  if (latest.bodhiCatalogSource === source) return { reason: "already mirrored" };

  protectedHead(api, "dev");
  const comparison = api("compare/" + latest.bodhiCatalogSource + "..." + source);
  assert.equal(comparison.status, "ahead", "The protected catalog must advance the published history");
  assert.equal(comparison.merge_base_commit.sha, latest.bodhiCatalogSource);
  const merges = api("commits/" + source + "/pulls").filter((pr) =>
    pr.base?.repo?.full_name === REPO && pr.base.ref === STABLE && pr.state === "closed"
    && pr.merged_at && pr.merge_commit_sha === source);
  assert.equal(merges.length, 1, "Expected a confirmed catalog PR merge at the protected head");

  const runs = publicationRuns(api);
  const manual = runs.filter((run) => run.display_title === "Bodhi npm catalogs (publish)");
  if (manual.some((run) => run.status !== "completed")) return { reason: "manual publication in progress" };
  const same = runs.filter((run) => run.display_title === "Mirror Bodhi catalogs " + source);
  if (same.some((run) => run.status !== "completed")) return { reason: "publication in progress" };
  for (const run of manual) {
    // An earlier run may have been rerun against the newly merged snapshot.
    if (Date.parse(run.updated_at) < Date.parse(merges[0].merged_at)) continue;
    if (receipts(run, api).includes(source)) same.push(run);
  }
  if (same.some((run) => run.conclusion === "success")) {
    throw new Error("A successful publication no longer matches npm latest. Verify the retained receipt.");
  }
  // Avoid repacking or blindly retrying an uncertain upload after a failure.
  assert.equal(same.length, 0, "Inspect the failed mirror run and resume its retained output");
  assert.equal(protectedHead(api, STABLE), source, "The catalog advanced during reconciliation");
  return { source, reason: "approved catalog PR #" + merges[0].number + " is ahead of npm" };
}

if (require.main === module) {
  plan().then(({ source, reason }) => {
    console.log(reason);
    if (source && process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, "source=" + source + "\n");
  }).catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}

module.exports = { plan, manualSources };
