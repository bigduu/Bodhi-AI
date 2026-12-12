"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { plan } = require("./reconcile-npm-catalog.cjs");

const source = "a".repeat(40);
const previous = "b".repeat(40);
const published = { name: "@bigduu/bodhi-stable-catalog", version: "1.0.40", bodhiCatalogSource: previous };
const merge = { number: 479, state: "closed", merged_at: "2026-12-11T06:37:55Z", merge_commit_sha: source,
  base: { ref: "components-stable", repo: { full_name: "bigduu/Bodhi-AI" } } };
const run = { display_title: "Mirror Bodhi catalogs " + source, status: "in_progress" };

function request({ metadata = published, runs = [], comparison = "ahead", prs = [merge],
  unprotected, moved = false } = {}) {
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
    return { workflow_runs: runs };
  }, async (name) => {
    assert.equal(name, "latest");
    return metadata;
  });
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
