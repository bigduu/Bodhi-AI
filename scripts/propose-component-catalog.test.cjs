"use strict";
const assert = require("node:assert/strict");
const { test } = require("node:test");
const { createHash } = require("node:crypto");
const { readFileSync } = require("node:fs");
const { replacement, openDraft, successfulDiscoveries } = require("./propose-component-catalog.cjs");
const { seedCatalog } = require("./component-catalog.cjs");

const controller = { repository: "bigduu/Bodhi-AI", workflowRevision: "f".repeat(40), runId: "345", runAttempt: "2" };
const source = "a".repeat(40);
const hash = (bytes) => createHash("sha256").update(bytes).digest("hex");

function fixture(component) {
  const data = structuredClone(require("../src-tauri/src/component_channel/fixture/channel-v1.json"));
  const initial = data.combinations[0];
  for (const asset of initial.bamboo.artifacts) {
    asset.browserRuntime = { assetName: "bamboo-browser-runtime-v1-" + asset.target + ".tar.gz",
      archive: { sha256: "1".repeat(64), sizeBytes: 12 }, receiptSha256: "2".repeat(64) };
  }
  const catalogs = {}, inputs = {};
  for (const kind of ["bamboo", "lotus"]) {
    const catalog = seedCatalog(kind, data, initial.sequence);
    const baseline = { version: catalog.recommendedVersion, revision: 1, branchRevision: source,
      sha256: hash(JSON.stringify(catalog)) };
    inputs[kind] = { catalog, baseline };
    catalogs[kind] = structuredClone(baseline);
  }
  const release = { ...initial[component], version: "2026.12.12" };
  const candidate = { kind: "bodhi-single-component-candidate/v1", component, catalog: catalogs[component],
    release, changes: ["Verified release"] };
  const bytes = Buffer.from(JSON.stringify(candidate));
  const pair = { ...initial, [component]: release };
  const target = "x86_64-unknown-linux-gnu";
  const kernel = pair.bamboo.artifacts.find((asset) => asset.target === target);
  const proof = {
    schemaVersion: 1, kind: "bodhi-component-compatibility/v1", component, candidateSha256: hash(bytes),
    catalogs, controller: structuredClone(controller), target, lotus: pair.lotus,
    bamboo: { schemaVersion: 1, version: pair.bamboo.version, sourceRevision: pair.bamboo.sourceRevision,
      target, buildMode: "embedded", embeddedFrontend: true, manifestSha256: pair.bamboo.manifest.sha256,
      assetName: kernel.assetName, ...kernel.executable, browserHostSha256: pair.bamboo.browserHost.sha256 },
    bootstrap: { server: { version: pair.bamboo.version } }, normalShutdown: true, portReleased: true, indexSha256: "e".repeat(64),
  };
  return { inputs, proof, bytes, prepare: () => replacement(component, bytes, proof, controller, (kind) => inputs[kind]) };
}

test("the exact discovery receipt generates only the next single-component catalog", async () => {
  for (const kind of ["bamboo", "lotus"]) {
    const { prepare, inputs } = fixture(kind);
    const plan = await prepare();
    assert.equal(plan.filename, kind + "-v1.json");
    const updated = JSON.parse(plan.content);
    assert.equal(updated.recommendedVersion, "2026.12.12");
    assert.equal(updated.revision, 2);
    assert.deepEqual(updated.releases.slice(0, -1), inputs[kind].catalog.releases);
    inputs[kind].catalog.releases.push(updated.releases.at(-1));
    assert.equal(await prepare(), null);
  }
});

test("a changed controller, peer, artifact, baseline or failed probe cannot propose a catalog", async () => {
  for (const change of [
    (f) => f.proof.controller.runAttempt = "1", (f) => f.proof.controller.workflowRevision = source,
    (f) => f.proof.candidateSha256 = "f".repeat(64), (f) => f.proof.catalogs.bamboo.revision++,
    (f) => f.proof.bamboo.sha256 = "d".repeat(64), (f) => f.proof.lotus.version = "2026.12.9",
    (f) => f.proof.normalShutdown = false, (f) => f.proof.portReleased = false,
    (f) => f.inputs.bamboo.baseline.branchRevision = "2".repeat(40),
    (f) => f.inputs.lotus.baseline.sha256 = "2".repeat(64),
  ]) {
    const fx = fixture("lotus");
    change(fx);
    await assert.rejects(fx.prepare());
  }
});

test("the writer creates one new review ref, recovers an identical orphan and never merges", async () => {
  const plan = await fixture("lotus").prepare();
  const artifact = { name: "component-candidate-lotus-345-2", id: 617, workflow_run: { id: 345 } };
  const calls = [];
  function request(route, data) {
    if (data) calls.push([route, data]);
    if (route.startsWith("branches/")) return { protected: true, commit: { sha: source } };
    if (route.startsWith("pulls?") || route.startsWith("git/matching-refs/")) return [];
    if (route.startsWith("git/commits/")) return { tree: { sha: "base-tree" } };
    if (route === "git/trees") return { sha: "new-tree" };
    if (route === "git/commits") return { sha: "commit" };
    if (route === "pulls") return { number: 16 };
  }
  const run = (api) => openDraft(plan, controller, artifact, api);
  assert.equal(run((route) => route.startsWith("pulls?") ? [{}] : request(route)), false);
  assert.throws(() => run(() => ({ protected: true, commit: { sha: "x".repeat(40) } })), /moved/);
  assert.deepEqual(calls, []);
  assert.equal(run(request), true);
  assert.deepEqual(calls.map(([route]) => route), ["git/trees", "git/commits", "git/refs", "pulls", "issues/16/labels"]);
  assert.deepEqual(calls[0][1].tree.map((file) => file.path), ["lotus-v1.json"]);
  assert.equal(calls[3][1].base, "components-stable");
  assert.equal(calls[3][1].draft, true);
  assert.match(calls[3][1].body, /runs\/345\/artifacts\/617/);
  const ref = calls[2][1].ref;
  assert.match(ref, /^refs\/heads\/bodhi\/catalog\/lotus-/);
  const recover = (tree) => (route, data) => {
    if (route.startsWith("git/matching-refs/")) return [{ ref, object: { sha: "orphan" } }];
    if (route === "git/commits/orphan") return { parents: [{ sha: source }], tree: { sha: tree } };
    return request(route, data);
  };
  calls.length = 0;
  assert.throws(() => run(recover("different")));
  assert.equal(run(recover("new-tree")), true);
  assert.ok(!calls.some(([route]) => route === "git/refs"));
});

test("a failing discovery cannot propose its own files or block a successful peer from this attempt", () => {
  const job = (component, conclusion) => ({
    name: "Discover published " + component + " updates", status: "completed", conclusion,
    run_id: 345, run_attempt: 2, head_sha: controller.workflowRevision,
  });
  const select = (...jobs) => successfulDiscoveries(controller, (path) => {
    assert.equal(path, "actions/runs/345/attempts/2/jobs?per_page=100");
    return { jobs, total_count: jobs.length };
  });
  const bamboo = job("bamboo", "success"), lotus = job("lotus", "success");
  assert.deepEqual(select(bamboo, lotus), ["bamboo", "lotus"]);
  assert.deepEqual(select(bamboo, job("lotus", "failure")), ["bamboo"]);
  assert.deepEqual(select(job("bamboo", "failure"), lotus), ["lotus"]);
  assert.deepEqual(select(job("bamboo", "cancelled"), job("lotus", "skipped")), []);
  for (const changed of [{ run_id: 344 }, { run_attempt: 1 }, { head_sha: source },
    { status: "in_progress" }, { name: "Other successful job" }]) {
    assert.deepEqual(select({ ...lotus, ...changed }), []);
  }
  assert.deepEqual(select(bamboo, bamboo, lotus), ["lotus"]);
  assert.throws(() => successfulDiscoveries(controller, () => ({ jobs: [bamboo], total_count: 101 })));
});

test("the native probe stays read-only and the conditional writer only loads this run's files", () => {
  const workflow = readFileSync(require.resolve("../.github/workflows/prepare-components.yml"), "utf8");
  const [discover, tail] = workflow.split("\n  discover:\n")[1].split("\n  propose:\n");
  assert.doesNotMatch(discover, /: write/);
  assert.match(discover, /propose-component-catalog.cjs prepare/);
  const writer = tail.split("\n  prepare_npm_catalog:\n")[0];
  assert.match(writer, /needs: discover/);
  assert.match(writer, /!cancelled\(\) && \(needs\.discover\.result == 'success' \|\| needs\.discover\.result == 'failure'\)/);
  assert.match(discover, /name: Discover published \$\{\{ matrix\.component \}\} updates/);
  assert.match(discover, /fail-fast: false/);
  assert.match(writer, /github.ref_protected && vars.BODHI_AUTO_CATALOG_PRS == 'true'/);
  assert.match(writer, /pattern: component-candidate-\*-\$\{\{ github.run_id \}\}-\$\{\{ github.run_attempt \}\}/);
  assert.doesNotMatch(writer, /secrets\.|run-id:|id-token:|npm publish|verify-component-compatibility.cjs/);
});
