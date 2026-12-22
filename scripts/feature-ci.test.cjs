const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execFileSync, spawnSync } = require("node:child_process");
const { test } = require("node:test");
const { FEATURE_WORKFLOW_BLOB, ARM64_FEATURE_WORKFLOW_BLOB, FORK_FEATURE_WORKFLOW_BLOB, APPKIT_FEATURE_WORKFLOW_BLOB, LEGACY_FEATURE_WORKFLOW_BLOB,
  featureTargets, FEATURE_CONTEXT_SCHEMA, ADMISSION_SCHEMA } = require("./release-source.cjs");
const processEnv = Object.fromEntries(["PATH", "HOME", "USERPROFILE", "SystemRoot", "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL"]
  .filter(key => process.env[key] !== undefined).map(key => [key, process.env[key]]));

const workflow = fs.readFileSync(path.join(__dirname, "../.github/workflows/ci.yml"), "utf8");
const blobOf = input => execFileSync("git", ["hash-object", "--stdin"], { input, encoding: "utf8", env: processEnv }).trim();
const workflowBlob = blobOf(workflow);
const forkProducer = [FORK_FEATURE_WORKFLOW_BLOB, APPKIT_FEATURE_WORKFLOW_BLOB].includes(workflowBlob);
// SHA256 of the 2,118 UTF-8 heredoc-body bytes (indentation/final LF included)
// independently extracted from the real Alpha CI blob 85fd611d3ee5171eb70b9c5a28d53c92a2c09c50.
// Keep this literal; runtime policy checks must not require historical Git objects.
const ORIGINAL_CONTEXT_WRITER_SHA256 = "15d48e67b95f619f44bda9434ffe058c7b2bcd5d441bd6b37bccbf88a30c7093";
const FORK_CONTEXT_WRITER_SHA256 = "9fc364f9b37973fe3a6f2f6eef329e13f9215590245dcb5b1d1e51d3dc5c2c59";
const job = (id) => {
  const match = workflow.match(new RegExp(`^  ${id}:\\n([\\s\\S]*?)(?=^  [a-z][a-z0-9-]*:|$(?![\\s\\S]))`, "m"));
  assert.ok(match, `Missing job ${id}`);
  return match[1];
};

test("CI splits Dev tests from read-only Main admission with no push/release producer", () => {
  const triggers = workflow.slice(workflow.indexOf("on:"), workflow.indexOf("permissions:"));
  assert.match(triggers, /pull_request:\n    branches: \[dev\]/);
  assert.match(triggers, /pull_request_target:\n    branches: \[main\]/);
  assert.match(triggers, /types: \[opened, synchronize, reopened, edited, ready_for_review\]/);
  assert.doesNotMatch(triggers, /push:|workflow_dispatch:|release|paths:/);
  assert.match(workflow, /group: bodhi-feature-\$\{\{ github.event.pull_request.number \}\}/);
  assert.doesNotMatch(workflow, /contents: write|secrets\.|tauri-action|upload-artifact|cargo build|cargo test[^\n]*--release|release\/bundle|prepare-crates-io-build/);
});
test("the context producer agrees with admission and records before any product or unit command", () => {
  assert.ok(forkProducer || [FEATURE_WORKFLOW_BLOB, ARM64_FEATURE_WORKFLOW_BLOB].includes(workflowBlob));
  assert.notEqual(workflowBlob, LEGACY_FEATURE_WORKFLOW_BLOB);
  assert.equal(FEATURE_CONTEXT_SCHEMA, "bodhi-feature-context/v1"); assert.equal(ADMISSION_SCHEMA, 2);
  assert.equal([...workflow.matchAll(/^  [a-z][a-z0-9-]*:\n    name:/gm)].length, 5);
  const writers = ["unit-node", "native-tests"].map(id => {
    const writer = job(id).match(/          node <<'NODE'\n([\s\S]*?)^          NODE$/m);
    assert.ok(writer, `Missing source writer for ${id}`);
    return writer[1];
  });
  assert.equal(writers.length, 2); assert.equal(writers[0], writers[1]);
  const digest = forkProducer ? FORK_CONTEXT_WRITER_SHA256 : ORIGINAL_CONTEXT_WRITER_SHA256;
  assert.deepEqual(writers.map(writer => createHash("sha256").update(writer, "utf8").digest("hex")),
    [digest, digest], "Source writer must match the exact reviewed producer");
  assert.match(writers[0], /schema: 'bodhi-feature-context\/v1'/);
  assert.doesNotMatch(writers[0], /require\(['"]\.\//);
  for (const id of ["unit-node", "native-tests"]) {
    const block = job(id), record = block.indexOf("node <<'NODE'");
    assert.ok(record > block.indexOf("uses: actions/checkout@v6") && record < block.indexOf("uses: actions/setup-node@v6"));
    assert.match(block.slice(0, record), /name: Require the exact feature merge source\n        shell: bash/);
  }
  assert.doesNotMatch(workflow, /GITHUB_(?:SHA|REF|RUN_ID|RUN_ATTEMPT)\s*[:=]/);
});
test("context-writer policy works in a real depth-one checkout without historical Alpha objects", t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-context-policy-shallow-"));
  t.after(() => fs.rmSync(temporary, { recursive: true, force: true }));
  const checkout = path.join(temporary, "checkout"), root = path.resolve(__dirname, "..");
  execFileSync("git", ["-c", `core.hooksPath=${path.join(temporary, "empty-hooks")}`, "-c", "advice.detachedHead=false",
    "clone", "--quiet", "--no-local", "--depth=1", root, checkout], { env: processEnv, stdio: "pipe" });
  execFileSync("git", ["-c", `core.hooksPath=${path.join(temporary, "empty-hooks")}`, "checkout", "--quiet", "--detach"], { cwd: checkout, env: processEnv, stdio: "pipe" });
  assert.equal(execFileSync("git", ["rev-parse", "--is-shallow-repository"], { cwd: checkout, env: processEnv, encoding: "utf8" }).trim(), "true");
  assert.notEqual(spawnSync("git", ["symbolic-ref", "-q", "HEAD"], { cwd: checkout, env: processEnv }).status, 0);
  assert.equal(execFileSync("git", ["rev-parse", "HEAD"], { cwd: checkout, env: processEnv, encoding: "utf8" }).trim(),
    execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, env: processEnv, encoding: "utf8" }).trim());
  const historical = spawnSync("git", ["cat-file", "-e", require("./release-source.cjs").CONTEXT_WORKFLOW_BLOB], { cwd: checkout, env: processEnv, encoding: "utf8" });
  assert.notEqual(historical.status, 0, "Depth-one fixture must really lack the Alpha workflow blob");
  // Run the current test and verifier together, even before they are committed.
  // Filter the child to avoid recursively cloning itself.
  for (const file of ["feature-ci.test.cjs", "release-source.cjs"]) {
    fs.copyFileSync(path.join(__dirname, file), path.join(checkout, "scripts", file));
  }
  const child = spawnSync(process.execPath, ["--test", "--test-reporter=tap", "--test-name-pattern=^the context producer agrees",
    "scripts/feature-ci.test.cjs"], { cwd: checkout, env: processEnv, encoding: "utf8", maxBuffer: 1024 ** 2 });
  assert.equal(child.status, 0, child.stdout + child.stderr);
  assert.match(child.stdout, /ok \d+ - the context producer agrees/);
});
test("fork feature CI stays on GitHub-hosted read-only PR jobs without shared caches", () => {
  if (!forkProducer) return;
  assert.match(workflow, /permissions:\n  contents: read/);
  assert.doesNotMatch(workflow, /self-hosted|allow-unsafe-pr-checkout|secrets\./);
  for (const id of ["unit-node", "native-tests"]) {
    const block = job(id);
    assert.match(block, /pull_request' && github.base_ref == 'dev'/);
    assert.match(block, /persist-credentials: false/);
    assert.match(block, /pr\.head\.repo\.fork === true/);
    assert.match(block, /package-manager-cache: false/);
  }
  const native = job("native-tests");
  for (const name of ["Cache exact published Bamboo assets", "Rust test cache"]) {
    assert.ok(native.includes(name + "\n        if: github.event.pull_request.head.repo.full_name == github.repository"));
  }
});

test("the reviewed five-target producer runs every AppKit check in Apple Silicon debug verification", () => {
  assert.equal(workflowBlob, FORK_FEATURE_WORKFLOW_BLOB);
  assert.ok(job("native-tests").includes('run: npm run verify:assembly -- "${{ matrix.target }}" --assembly=debug'));
  assert.equal(require("../package.json").scripts["verify:assembly"], "node scripts/verify-assembly.cjs");
  const entrypoint = fs.readFileSync(path.join(__dirname, "verify-assembly.cjs"), "utf8");
  assert.match(entrypoint, /if \(mode === "--assembly=debug"\) \{[^}]*verifyAppKit\(target\);\s+verifyDebugAssembly\(ROOT, target, receipt\);/);
  const { verifyAppKit } = require("./verify-assembly.cjs");
  const target = "aarch64-apple-darwin";
  const calls = [];
  const record = (cmd, args, options) => {
    assert.equal(options.cwd, path.resolve(__dirname, "../native-macos"));
    assert.equal(options.env.PATH, "/usr/bin:/bin:/usr/sbin:/sbin");
    calls.push([cmd, ...args]);
  };
  for (const other of featureTargets(workflowBlob).filter(t => t !== target)) verifyAppKit(other, record);
  assert.deepEqual(calls, []);
  verifyAppKit(target, record);
  const swift = fs.readdirSync(path.resolve(__dirname, "../native-macos/browser-host"))
    .filter(name => name.endsWith(".swift")).sort().map(name => "browser-host/" + name);
  assert.deepEqual(calls, [
    ["python3", "-B", "-m", "unittest", "test_assembly.InputTests", "test_desktop"],
    ["python3", "-B", "browser-tools/tests/test_browser_tools.py"],
    ["swiftc", "-warnings-as-errors", "-typecheck", ...swift, "browser-tools/ExtensionStore.swift", "browser-tools/Policy.swift"],
  ]);
  for (let stop = 0; stop < calls.length; stop++) {
    let index = 0;
    assert.throws(() => verifyAppKit(target, () => {
      if (index++ === stop) throw new Error("failed AppKit check");
    }), /failed AppKit check/);
    assert.equal(index, stop + 1);
  }
});

test("Main executes only the base controller verifier, and all feature jobs skip on Main", () => {
  const main = job("main-admission");
  assert.match(main, /name: Main Admission/); assert.match(main, /github.event_name == 'pull_request_target' && github.base_ref == 'main'/);
  assert.match(main, /ref: \$\{\{ github.workflow_sha \}\}/);
  assert.match(main, /run: node scripts\/main-admission.cjs/);
  assert.doesNotMatch(main, /needs:|setup-node|\brust\b|cache|npm |cargo |tauri|upload|contents: write|actions: write|head.sha|exit 0|\|\| true/);
  assert.doesNotMatch(main, /!cancelled\(\)/, "A selected Main gate cannot become a successful conditional skip on cancellation");
  for (const id of ["unit-node", "native-tests", "unit-tests", "e2e-tests"])
    assert.match(job(id), /if: .*github.event_name == 'pull_request' && github.base_ref == 'dev'/);
});
test("a same-name candidate pull_request stub cannot change the trusted Target job definition", () => {
  const triggers = workflow.slice(workflow.indexOf("on:"), workflow.indexOf("permissions:"));
  assert.match(triggers, /pull_request_target:\n    branches: \[main\]/);
  assert.doesNotMatch(triggers, /pull_request:\n    branches: \[[^\]]*main/);
  const candidate = workflow.replace("run: node scripts/main-admission.cjs", "run: 'true'");
  assert.match(candidate, /name: Main Admission/); assert.match(candidate, /run: 'true'/);
  // GitHub selects the base definition for Target. Never select candidate text
  // or a candidate checkout/dispatch to establish this Main check's authority.
  assert.match(job("main-admission"), /github.event_name == 'pull_request_target'/);
  assert.doesNotMatch(job("main-admission"), /run: 'true'|head.sha|pull\/.*merge|allow-unsafe-pr-checkout/);
});

test("each native target compiles once for Unit and E2E and consumes the same debug assembly", () => {
  const native = job("native-tests");
  assert.match(native, /fail-fast: false/);
  const runners = {
    "x86_64-unknown-linux-gnu": "ubuntu-22.04",
    "aarch64-unknown-linux-gnu": "ubuntu-22.04-arm",
    "aarch64-apple-darwin": "macos-latest",
    "x86_64-pc-windows-msvc": "windows-latest",
    "aarch64-pc-windows-msvc": "windows-11-arm",
  };
  const matrix = [...native.matchAll(/^          - platform: (\S+)\n            target: (\S+)$/gm)]
    .map(([, runner, target]) => [target, runner]);
  const targets = featureTargets(workflowBlob);
  assert.equal(matrix.length, targets.length);
  assert.deepEqual(Object.fromEntries(matrix), Object.fromEntries(targets.map(target => [target, runners[target]])));
  assert.equal([...workflow.matchAll(/run: cargo test\b/g)].length, 1);
  const compile = "run: cargo test --locked --manifest-path src-tauri/Cargo.toml --target ${{ matrix.target }}";
  const staging = native.indexOf("run: npm run build:sidecar:dev");
  const unit = native.indexOf(compile);
  const assembly = native.indexOf('run: npm run verify:assembly -- "${{ matrix.target }}" --assembly=debug');
  const actor = native.indexOf('run: node scripts/sidecar-bundle-smoke.cjs "${{ matrix.target }}" --assembly=debug');
  const browser = native.indexOf('run: node scripts/browser-bundle-smoke.cjs "${{ matrix.target }}" "target/${{ matrix.target }}/debug/browser-runtime"');
  assert.ok(staging > 0 && unit > staging && assembly > unit && actor > assembly && browser > actor);
  const architecture = native.indexOf("name: Verify native runner architecture");
  if (workflowBlob === ARM64_FEATURE_WORKFLOW_BLOB || forkProducer) {
    const rust = native.indexOf("uses: dtolnay/rust-toolchain@stable");
    assert.ok(rust >= 0 && architecture > rust && staging > architecture);
    assert.match(native, /architecture: \$\{\{ startsWith\(matrix.target, 'aarch64-'\) && 'arm64' \|\| 'x64' \}\}/);
    assert.match(native, /toolchain: 1\.99\.1-\$\{\{ matrix.target \}\}/);
    const gate = native.slice(architecture).split("\n      - name:", 1)[0];
    assert.match(gate, /assert\.equal\(process.arch/);
    assert.match(gate, /assert\.equal\(process.platform/);
    assert.match(gate, /execFileSync\("rustc", \["-vV"\]/);
    assert.doesNotMatch(gate, /\n        if:/);
  } else {
    assert.equal(architecture, -1);
  }
  assert.doesNotMatch(native, /continue-on-error|\|\| true|if: (?:false|always\(\))/);
  assert.match(native, /BAMBOO_SIDECAR_TARGET: \$\{\{ matrix.target \}\}/);
  assert.match(native, /TAURI_ENV_TARGET_TRIPLE: \$\{\{ matrix.target \}\}/);
});

test("both feature gates wait for actual tests and run after a selected dependency fails", () => {
  assert.match(job("unit-tests"), /name: Unit Tests\n    needs: \[unit-node, native-tests\]/);
  assert.match(job("e2e-tests"), /name: E2E Tests\n    needs: native-tests/);
  for (const id of ["unit-tests", "e2e-tests"]) {
    assert.match(job(id), /if: always\(\) && !cancelled\(\)/);
    assert.doesNotMatch(job(id), /continue-on-error|\|\| true|exit 0/);
  }
});

test("feature aggregate gates reject failed, skipped, cancelled and absent native results", {
  skip: process.platform === "win32" && "aggregate commands use the hosted Linux shell",
}, () => {
  for (const id of ["unit-tests", "e2e-tests"]) {
    const block = job(id);
    const match = block.match(/        run: \|\n([\s\S]*)/) || block.match(/        run: ([^\n]+)/);
    assert.ok(match);
    const script = match[1].replace(/^          /gm, "");
    const run = (overrides = {}) => spawnSync("bash", ["-e", "-o", "pipefail", "-c", script], {
      env: { ...processEnv, NODE_RESULT: "success", NATIVE_RESULT: "success", ...overrides }, encoding: "utf8",
    });
    assert.equal(run().status, 0);
    for (const NATIVE_RESULT of ["failure", "cancelled", "skipped", "", "unknown"]) {
      assert.notEqual(run({ NATIVE_RESULT }).status, 0, `${id} accepted ${NATIVE_RESULT}`);
    }
    if (id === "unit-tests") {
      for (const NODE_RESULT of ["failure", "cancelled", "skipped", "", "unknown"]) {
        assert.notEqual(run({ NODE_RESULT }).status, 0, `Unit accepted ${NODE_RESULT}`);
      }
    }
  }
});
