"use strict";
// Only trusted discovery receipts enter this controller. No producer code runs here.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const { readCatalog } = require("./prepare-component-candidate.cjs");
const { selectPair } = require("./verify-component-compatibility.cjs");
const { compareVersions, recommendCandidate, catalogFilename, MAX_CATALOG_BYTES } = require("./component-catalog.cjs");

const repo = "bigduu/Bodhi-AI";
const base = "components-stable";
const digest = (bytes) => createHash("sha256").update(bytes).digest("hex");

function api(route, payload) {
  const args = ["api", "--hostname", "github.com", "repos/" + repo + "/" + route];
  if (payload) args.push("--method", "POST", "--input", "-");
  return JSON.parse(execFileSync("gh", args, { input: payload && JSON.stringify(payload),
    encoding: "utf8", timeout: 30_000, maxBuffer: 8 * 1024 * 1024 }));
}

async function replacement(component, bytes, proof, controller, read = readCatalog) {
  const filename = catalogFilename(component);
  const candidate = JSON.parse(bytes);
  assert.equal(candidate.component, component);
  assert.equal(proof.schemaVersion, 1);
  assert.equal(proof.kind, "bodhi-component-compatibility/v1");
  assert.equal(proof.component, component);
  assert.equal(proof.candidateSha256, digest(bytes), "Candidate differs from the tested bytes");
  assert.deepEqual(proof.controller, controller, "Wrong discovery run or attempt");
  assert.equal(proof.target, "x86_64-unknown-linux-gnu");
  assert.equal(proof.normalShutdown, true);
  assert.equal(proof.portReleased, true);
  assert.match(proof.indexSha256, /^[a-f0-9]{64}$/);
  const [bamboo, lotus] = await Promise.all([read("bamboo"), read("lotus")]);
  const pair = await selectPair(candidate, (kind) => ({ bamboo, lotus })[kind]);
  assert.deepEqual(proof.catalogs, pair.catalogs, "The tested catalog or peer changed");
  assert.deepEqual(proof.lotus, pair.lotus);
  const kernel = pair.bamboo.artifacts.find((asset) => asset.target === proof.target);
  assert.ok(kernel, "Missing proven native executable");
  assert.deepEqual(proof.bamboo, {
    schemaVersion: 1, version: pair.bamboo.version, sourceRevision: pair.bamboo.sourceRevision,
    target: proof.target, buildMode: "embedded", embeddedFrontend: true, manifestSha256: pair.bamboo.manifest.sha256,
    assetName: kernel.assetName, ...kernel.executable, browserHostSha256: pair.bamboo.browserHost.sha256,
  });
  assert.equal(proof.bootstrap.server.version, pair.bamboo.version);
  const { catalog, baseline } = component === "bamboo" ? bamboo : lotus;
  const version = candidate.release.version;
  // A held recommendation can be deliberate. Never reselect an already listed version.
  if (!baseline.version || catalog.releases.at(-1)?.release.version !== baseline.version
      || compareVersions(version, baseline.version) <= 0) return null;
  const updated = recommendCandidate(component, catalog, baseline, candidate);
  const content = JSON.stringify(updated, null, 2) + "\n";
  assert.ok(Buffer.byteLength(content) <= MAX_CATALOG_BYTES);
  return { filename, component, version, source: baseline.branchRevision, content,
    candidateDigest: proof.candidateSha256, bamboo: pair.bamboo.version, lotus: pair.lotus.version };
}

function openDraft(plan, controller, artifact, request = api) {
  const { component, version, source, filename, content } = plan;
  const branch = "bodhi/catalog/" + component + "-" + version + "-" + source.slice(0, 12);
  const head = "bigduu:" + branch;
  const current = () => {
    const stable = request("branches/" + base);
    assert.ok(stable.protected && stable.commit.sha === source, "Stable branch moved. Re-probe the pair.");
  };
  current();
  // Serialize changes to the shared snapshot, including manually prepared reviews.
  if (request("pulls?state=open&base=" + base).length ||
      request("pulls?state=all&base=" + base + "&head=" + encodeURIComponent(head)).length) return false;
  assert.ok(Number.isSafeInteger(artifact.id) && artifact.id > 0 && !artifact.expired);
  assert.equal(artifact.name, artifactName(component, controller));
  assert.equal(String(artifact.workflow_run.id), controller.runId);
  const title = "Recommend " + (component === "lotus" ? "Lotus Next" : "Bamboo") + " " + version;
  const tree = request("git/trees", { base_tree: request("git/commits/" + source).tree.sha,
    tree: [{ path: filename, type: "blob", mode: "100644", content }] });
  const ref = "refs/heads/" + branch;
  const existing = request("git/matching-refs/heads/" + branch).find((entry) => entry.ref === ref);
  if (existing) {
    // Recover an interrupted PR creation only when both tree and parent are exact.
    const commit = request("git/commits/" + existing.object.sha);
    assert.deepEqual(commit.parents.map((p) => p.sha), [source]);
    assert.equal(commit.tree.sha, tree.sha);
  } else {
    const commit = request("git/commits", { message: "chore: " + title, tree: tree.sha, parents: [source] });
    current();
    request("git/refs", { ref, sha: commit.sha });
  }
  current();
  const run = "https://github.com/" + repo + "/actions/runs/" + controller.runId;
  const body = [
    "## Summary", "Recommend the verified " + component + " release from catalog commit `" + source + "`.",
    "", "## Test plan", "The [native probe](" + run + "/attempts/" + controller.runAttempt +
      ") checked Bamboo " + plan.bamboo + " with Lotus " + plan.lotus + " on Linux x64.",
    "Review [the candidate and compatibility receipt](" + run + "/artifacts/" + artifact.id + ").",
    "Candidate SHA-256 is `" + plan.candidateDigest + "`.",
    "Confirm the protected base and peer are unchanged before approval.",
    "", "## Screenshots", "Catalog data only.",
  ].join("\n");
  const pr = request("pulls", { title, head, base, body, draft: true });
  request("issues/" + pr.number + "/labels", { labels: ["review:needed"] });
  return true;
}

function artifactName(component, controller) {
  return "component-candidate-" + component + "-" + controller.runId + "-" + controller.runAttempt;
}

// An aggregate matrix failure need not block a verified peer. Never trust a
// file left by an unsuccessful job or copied from an earlier run attempt.
function successfulDiscoveries(controller, request = api) {
  const { runId, runAttempt, workflowRevision } = controller;
  const { jobs, total_count } = request("actions/runs/" + runId + "/attempts/" + runAttempt + "/jobs?per_page=100");
  assert.equal(jobs.length, total_count, "Incomplete discovery job list");
  return ["bamboo", "lotus"].filter((component) => {
    const matches = jobs.filter((job) => job.name === "Discover published " + component + " updates");
    if (matches.length !== 1) return false;
    const [job] = matches;
    return String(job.run_id) === runId && String(job.run_attempt) === runAttempt
      && job.head_sha === workflowRevision && job.status === "completed" && job.conclusion === "success";
  });
}

async function main([action, root, selected]) {
  const env = process.env;
  assert.equal(env.GITHUB_REPOSITORY, repo);
  assert.equal(env.GITHUB_REF, "refs/heads/main");
  assert.equal(env.GITHUB_REF_PROTECTED, "true");
  assert.ok(["schedule", "workflow_dispatch"].includes(env.GITHUB_EVENT_NAME));
  assert.match(env.GITHUB_WORKFLOW_SHA, /^[a-f0-9]{40}$/);
  assert.match(env.GITHUB_RUN_ID, /^[1-9][0-9]*$/);
  assert.match(env.GITHUB_RUN_ATTEMPT, /^[1-9][0-9]*$/);
  const controller = { repository: repo, workflowRevision: env.GITHUB_WORKFLOW_SHA,
    runId: env.GITHUB_RUN_ID, runAttempt: env.GITHUB_RUN_ATTEMPT };
  assert.ok(["prepare", "draft"].includes(action));
  if (action === "draft") assert.equal(env.BODHI_AUTO_CATALOG_PRS, "true");
  for (const component of action === "prepare" ? [selected] : successfulDiscoveries(controller)) {
    const name = artifactName(component, controller);
    const directory = action === "prepare" ? root : path.join(root, name);
    if (action === "draft" && !fs.existsSync(directory)) continue;
    const read = (file) => fs.readFileSync(path.join(directory, file));
    const plan = await replacement(component, read("component-candidate.json"),
      JSON.parse(read("component-compatibility.json")), controller);
    if (!plan) continue;
    if (action === "prepare") {
      fs.writeFileSync(path.join(root, plan.filename), plan.content, { flag: "wx" });
    } else {
      assert.equal(read(plan.filename).toString(), plan.content);
      const { artifacts } = api("actions/runs/" + controller.runId + "/artifacts?name=" + name);
      assert.equal(artifacts.length, 1);
      if (openDraft(plan, controller, artifacts[0])) break;
    }
  }
}

if (require.main === module) main(process.argv.slice(2)).catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
module.exports = { replacement, openDraft, successfulDiscoveries };
