"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { plan, manualSources } = require("./reconcile-npm-catalog.cjs");

const source = "a".repeat(40);
const previous = "b".repeat(40);
const published = { name: "@bigduu/bodhi-stable-catalog", version: "1.0.40", bodhiCatalogSource: previous };
const merge = { number: 479, state: "closed", merged_at: "2026-12-11T06:37:55Z", merge_commit_sha: source,
  base: { ref: "components-stable", repo: { full_name: "bigduu/Bodhi-AI" } } };
const run = { display_title: "Mirror Bodhi catalogs " + source, status: "in_progress" };

function request({ metadata = published, runs = [], comparison = "ahead", prs = [merge],
  unprotected, moved = false, receipts } = {}) {
  let reads = 0;
  return plan((route) => {
    if (route.startsWith("branches/")) {
      const name = route.split("/")[1];
      if (name === "components-stable") reads++;
      return { name, protected: name !== unprotected, commit: { sha: moved && reads > 1 ? previous : source } };
    }
    if (route === "compare/" + previous + "..." + source) {
      return { status: comparison, merge_base_commit: { sha: previous } };
    }
    if (route === "commits/" + source + "/pulls") return prs;
    assert.match(route, /^actions\/workflows\/prepare-components\.yml\/runs\?branch=dev&event=workflow_dispatch/);
    const page = Number(new URL("https://example.invalid/" + route).searchParams.get("page") || 1);
    return { total_count: runs.length, workflow_runs: runs.slice((page - 1) * 100, page * 100) };
  }, async (name) => {
    assert.equal(name, "latest");
    return metadata;
  }, receipts);
}

test("only a confirmed newer protected merge can request the Dev publisher", async () => {
  assert.equal((await request()).source, source);
  assert.equal((await request({ metadata: { ...published, bodhiCatalogSource: source } })).source, undefined);
  await assert.rejects(request({ metadata: null }), /initial staged/);
  await assert.rejects(request({ metadata: { ...published, bodhiCatalogSource: "invalid" } }));
  for (const unprotected of ["dev", "components-stable"]) {
    await assert.rejects(request({ unprotected }), /protected/);
  }
  for (const comparison of ["behind", "diverged", "identical"]) {
    await assert.rejects(request({ comparison }), /advance/);
  }
  for (const prs of [[], [merge, merge], [{ ...merge, merged_at: null }], [{ ...merge, merge_commit_sha: previous }],
    [{ ...merge, base: { ...merge.base, ref: "dev" } }]]) {
    await assert.rejects(request({ prs }), /confirmed/);
  }
  await assert.rejects(request({ moved: true }), /advanced/);
});

test("in-flight, failed and inconsistent publication attempts cannot trigger a second upload", async () => {
  assert.equal((await request({ runs: [run] })).source, undefined);
  assert.equal((await request({ runs: [{ ...run, display_title: "Unrelated request" }] })).source, source);
  await assert.rejects(request({ runs: [{ ...run, status: "completed", conclusion: "failure" }] }), /retained/);
  await assert.rejects(request({ runs: [{ ...run, status: "completed", conclusion: "success" }] }), /receipt/);
});

test("manual publishes without catalog_source protect the original archive across retries", async () => {
  const manual = { id: 71, display_title: "Bodhi npm catalogs (publish)", status: "completed",
    conclusion: "failure", updated_at: merge.merged_at };
  const never = () => assert.fail("Unnecessary download");
  assert.equal((await request({ runs: [{ ...manual, status: "in_progress" }], receipts: never })).source, undefined);
  assert.equal((await request({ runs: [{ ...manual, updated_at: "2026-12-10T09:25:00Z" }], receipts: never })).source, source);
  assert.equal((await request({ runs: [manual], receipts: () => [previous] })).source, source);
  const other = Array.from({ length: 100 }, (_, id) => ({ id: id + 100, display_title: "Bodhi npm catalogs (verify)" }));
  await assert.rejects(request({ runs: [...other, manual], receipts: () => [previous, source] }), /retained/);
  await assert.rejects(request({ runs: [{ ...manual, conclusion: "success" }], receipts: () => [source] }), /no longer matches/);
  await assert.rejects(request({ runs: [manual], receipts: () => { throw new Error("unavailable"); } }), /unavailable/);
  let pageCalls = 0;
  const shrunk = await plan((route) => {
    if (route.startsWith("branches/")) return { name: route.split("/")[1], protected: true, commit: { sha: source } };
    if (route === "compare/" + previous + "..." + source) return { status: "ahead", merge_base_commit: { sha: previous } };
    if (route === "commits/" + source + "/pulls") return [merge];
    pageCalls += 1;
    if (pageCalls === 1) return { total_count: 101, workflow_runs: other };
    if (pageCalls === 2) return { total_count: 99, workflow_runs: [] };
    return { total_count: 99, workflow_runs: [...other.slice(0, 98), run] };
  }, async () => published);
  assert.deepEqual(shrunk, { reason: "publication in progress" });
  assert.equal(pageCalls, 3);

  await assert.rejects(plan((route) => {
    if (route.startsWith("branches/")) return { name: route.split("/")[1], protected: true, commit: { sha: source } };
    if (route === "compare/" + previous + "..." + source) return { status: "ahead", merge_base_commit: { sha: previous } };
    if (route === "commits/" + source + "/pulls") return [merge];
    const page = Number(new URL("https://example.invalid/" + route).searchParams.get("page") || 1);
    return page === 1
      ? { total_count: 101, workflow_runs: other }
      : { total_count: 99, workflow_runs: [] };
  }, async () => published), /Incomplete catalog publication history/);

  let overlapCalls = 0;
  const overlapped = await plan((route) => {
    if (route.startsWith("branches/")) return { name: route.split("/")[1], protected: true, commit: { sha: source } };
    if (route === "compare/" + previous + "..." + source) return { status: "ahead", merge_base_commit: { sha: previous } };
    if (route === "commits/" + source + "/pulls") return [merge];
    overlapCalls += 1;
    if (overlapCalls === 1) return { total_count: 101, workflow_runs: other };
    if (overlapCalls === 2) return { total_count: 101, workflow_runs: [other[99]] };
    if (overlapCalls === 3) return { total_count: 101, workflow_runs: other };
    return { total_count: 101, workflow_runs: [{ ...run, id: 200 }] };
  }, async () => published);
  assert.deepEqual(overlapped, { reason: "publication in progress" });
  assert.equal(overlapCalls, 4);

  await assert.rejects(plan((route) => {
    if (route.startsWith("branches/")) return { name: route.split("/")[1], protected: true, commit: { sha: source } };
    if (route === "compare/" + previous + "..." + source) return { status: "ahead", merge_base_commit: { sha: previous } };
    if (route === "commits/" + source + "/pulls") return [merge];
    const page = Number(new URL("https://example.invalid/" + route).searchParams.get("page") || 1);
    return page === 1
      ? { total_count: 101, workflow_runs: other }
      : { total_count: 101, workflow_runs: [other[99]] };
  }, async () => published), /Incomplete catalog publication history/);
});

test("manual receipt lookup requires available originals from the correct run", () => {
  const run = { id: 71, run_attempt: 2 };
  const artifact = { id: 91, name: "bodhi-npm-catalog-71-1", expired: false, workflow_run: { id: 71 } };
  const sources = (artifacts, count = artifacts.length) => manualSources(run, (route) => {
    assert.equal(route, "actions/runs/71/artifacts?per_page=100");
    return { artifacts, total_count: count };
  }, (item) => item.id === 91 ? previous : source);
  const newer = { ...artifact, name: "bodhi-npm-catalog-71-2", id: 92 };
  assert.deepEqual(sources([artifact, newer]), [previous, source]);
  for (const invalid of [[], [{ ...artifact, expired: true }], [{ ...artifact, workflow_run: { id: 81 } }],
    [{ ...artifact, name: "bodhi-npm-catalog-71-3" }], [artifact, artifact]]) {
    assert.throws(() => sources(invalid));
  }
  assert.throws(() => sources([artifact], 2));
});

test("the dispatcher checks out no source and cannot publish a package", () => {
  const read = (name) => fs.readFileSync(path.join(__dirname, "../.github/workflows", name + ".yml"), "utf8");
  const [plan, request] = read("reconcile-npm-catalog").split("\n  request:\n");
  assert.match(plan, /refs\/heads\/main' && github.ref_protected/);
  assert.match(plan, /BODHI_PAUSE_NPM_CATALOG/);
  assert.doesNotMatch(plan, /: write/);
  assert.match(request, /actions: write/);
  assert.match(request, /prepare-components.yml --repo bigduu\/Bodhi-AI --ref dev/);
  assert.match(request, /catalog_source="\$SOURCE"/);
  assert.doesNotMatch(request, /checkout|contents: write|secrets\.|id-token|npm publish/);
  const publisher = read("prepare-components");
  assert.match(publisher, /BODHI_EXPECTED_CATALOG: \$\{\{ inputs.catalog_source \}\}/);
  assert.match(publisher, /Mirror Bodhi catalogs \{0\}/);
});
