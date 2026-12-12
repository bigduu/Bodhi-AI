"use strict";

// This controller can request the existing protected Dev publisher. It never publishes.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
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

async function plan(api = github, registry = registryVersion) {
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

  const runs = api("actions/workflows/prepare-components.yml/runs?branch=dev&event=workflow_dispatch&per_page=100");
  const same = runs.workflow_runs.filter((run) => run.display_title === "Mirror Bodhi catalogs " + source);
  if (same.some((run) => run.status !== "completed")) return { reason: "publication in progress" };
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

module.exports = { plan };
