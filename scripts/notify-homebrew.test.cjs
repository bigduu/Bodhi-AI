"use strict";

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const workflow = name => fs.readFileSync(path.resolve(__dirname, "../.github/workflows", name + ".yml"), "utf8");
const yaml = workflow("notify-homebrew");
const [verify, dispatch] = yaml.split("        run: |\n").slice(1)
  .map(block => block.split("\n      - name:")[0].replace(/^          /gm, ""));
const repo = "bigduu/Bodhi-AI";
const publication = {
  id: 42, run_attempt: 2, path: ".github/workflows/release.yml", event: "workflow_dispatch",
  repository: { full_name: repo }, head_repository: { full_name: repo }, head_branch: "main",
  status: "completed", conclusion: "success",
};
const step = name => ({ name, status: "completed", conclusion: "success" });
const jobs = { total_count: 1, jobs: [
  { run_id: 42, run_attempt: 2, status: "completed", conclusion: "success", steps: [step("Publish the original draft")] },
] };

test("only protected main receives publication completions and explicit replays", () => {
  assert.match(workflow("release"), /^name: publish$/m);
  assert.match(workflow("release"), /- name: Publish the original draft$/m);
  assert.match(workflow("recover-release"), /^name: Recover original Bodhi release$/m);
  assert.match(yaml, /workflow_run:\n    workflows: \[publish, Recover original Bodhi release\]\n    types: \[completed\]\n    branches: \[main\]/);
  assert.match(yaml, /workflow_dispatch:\n    inputs:\n      release_run_id:/);
  assert.match(yaml, /github\.repository == 'bigduu\/Bodhi-AI' && github\.ref == 'refs\/heads\/main' && github\.ref_protected &&/);
  assert.match(yaml, /github\.event_name == 'workflow_run' && github\.event\.workflow_run\.conclusion == 'success'/);
  assert.match(yaml, /RUN_ID: \$\{\{ github\.event\.workflow_run\.id \|\| inputs\.release_run_id \}\}/);
  assert.match(yaml, /EXPECTED_ATTEMPT: \$\{\{ github\.event\.workflow_run\.run_attempt \}\}/);
  assert.match(yaml, /permissions:\n  actions: read\n\njobs:/);
  assert.doesNotMatch(yaml, /\buses:|continue-on-error|: write|secrets: inherit/);
  assert.equal(yaml.match(/\$\{\{\s*secrets\./g).length, 1);
  assert.match(yaml, /GH_TOKEN: \$\{\{ github\.token \}\}/);
  assert.match(yaml, /Request a stable release scan on the tap[\s\S]*GH_TOKEN: \$\{\{ secrets\.HOMEBREW_TAP_DISPATCH_TOKEN \}\}/);
  assert.doesNotMatch(verify, /gh workflow|DISPATCH_TOKEN/);
});

// Execute the actual workflow shells with an in-process stand-in for gh.
// Only synthetic job metadata and sentinel tokens are visible to the shell.
function execute({ run = publication, page = jobs, id = "42", attempt = "2", token = "tap-only", result = 0 } = {}) {
  const gh = [
    "gh() {",
    '  case "$*" in',
    '    "api repos/bigduu/Bodhi-AI/actions/runs/42") echo "$RUN";;',
    '    "api repos/bigduu/Bodhi-AI/actions/runs/42/attempts/2/jobs?per_page=100") echo "$JOBS";;',
    '    "workflow run update-tap.yml --repo bigduu/homebrew-tap --ref main")',
    '      [[ "$GH_TOKEN" == tap-only ]] || exit 19; echo dispatched; return "$RESULT";;',
    '    *) exit 20;;',
    "  esac",
    "}",
  ].join("\n");
  const shell = (script, env) => spawnSync("bash", ["-c", gh + "\n" + script], {
    env: { PATH: process.env.PATH, ...env }, encoding: "utf8",
  });
  const check = shell(verify, {
    GH_TOKEN: "read-only", RUN_ID: id, EXPECTED_ATTEMPT: attempt, RUN: JSON.stringify(run), JOBS: JSON.stringify(page),
  });
  if (check.status !== 0) return check;
  return shell(dispatch, { GH_TOKEN: token, RESULT: String(result) });
}

test("successful publication, manual replay and original recovery request the same stable scan", () => {
  function accepted(input) {
    const out = execute(input);
    assert.equal(out.status, 0, out.stderr);
    assert.equal(out.stdout.trim(), "dispatched");
  }
  accepted({});
  accepted({ attempt: "" });
  for (const name of ["Verify original immutable outputs and recover publication", "Recover the same verified draft or confirm its publication"]) {
    assert.ok(workflow("recover-release").includes("name: " + name));
    const page = structuredClone(jobs);
    page.jobs[0].steps = [step(name)];
    accepted({ run: { ...publication, path: ".github/workflows/recover-release.yml" }, page });
    assert.notEqual(execute({ page }).status, 0);
  }
});

test("foreign, stale, incomplete and unsuccessful runs cannot dispatch", () => {
  for (const changes of [
    { id: 43 }, { run_attempt: 3 }, { head_branch: "dev" }, { event: "pull_request" },
    { path: ".github/workflows/ci.yml" }, { status: "in_progress" }, { conclusion: "failure" },
    { conclusion: "cancelled" }, { repository: { full_name: "other/repo" } }, { head_repository: null },
  ]) assert.notEqual(execute({ run: { ...publication, ...changes } }).status, 0);
  for (const id of ["", "0", "../42", "42; exit 0"]) assert.notEqual(execute({ id }).status, 0);
  for (const change of [
    p => { p.total_count++; }, p => { p.jobs[0].conclusion = "failure"; }, p => { p.jobs[0].run_id++; },
    p => { p.jobs[0].run_attempt++; }, p => { p.jobs[0].steps = []; },
    p => { p.jobs[0].steps[0].conclusion = "skipped"; }, p => { p.jobs[0].steps.push(p.jobs[0].steps[0]); },
  ]) {
    const page = structuredClone(jobs);
    change(page);
    assert.notEqual(execute({ page }).status, 0);
  }
});

test("missing credentials and rejected dispatches are visible independently of publication", () => {
  const missing = execute({ token: "" });
  assert.notEqual(missing.status, 0);
  assert.match(missing.stdout, /six-hour tap scan/);
  const rejected = execute({ result: 17 });
  assert.equal(rejected.status, 17);
  assert.doesNotMatch(rejected.stdout + rejected.stderr, /tap-only/);
});
