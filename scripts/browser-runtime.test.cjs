const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const { LOCK, browserPaths, sha256File, signingIdentity, targetDetails, treeHash, verifyArchitecture, verifyRuntime } = require("./browser-runtime.cjs");

const LINUX_ARM64 = "aarch64-unknown-linux-gnu";
const WINDOWS_ARM64 = "aarch64-pc-windows-msvc";

test("nested browser code uses the outer release signing identity", () => {
  const previousApple = process.env.APPLE_SIGNING_IDENTITY;
  const previousRelease = process.env.BODHI_BROWSER_RUNTIME_RELEASE_BUILD;
  try {
    delete process.env.APPLE_SIGNING_IDENTITY;
    process.env.BODHI_BROWSER_RUNTIME_RELEASE_BUILD = "0";
    assert.equal(signingIdentity(), null);
    process.env.BODHI_BROWSER_RUNTIME_RELEASE_BUILD = "1";
    const configured = JSON.parse(fs.readFileSync(path.join(__dirname, "..", "src-tauri", "tauri.conf.json"), "utf8")).bundle.macOS.signingIdentity;
    assert.equal(signingIdentity(), configured);
    process.env.APPLE_SIGNING_IDENTITY = "-";
    assert.equal(signingIdentity(), "-");
  } finally {
    if (previousApple === undefined) delete process.env.APPLE_SIGNING_IDENTITY;
    else process.env.APPLE_SIGNING_IDENTITY = previousApple;
    if (previousRelease === undefined) delete process.env.BODHI_BROWSER_RUNTIME_RELEASE_BUILD;
    else process.env.BODHI_BROWSER_RUNTIME_RELEASE_BUILD = previousRelease;
  }
});

test("browser archives are pinned for every supported desktop runtime target", () => {
  for (const target of ["aarch64-apple-darwin", LINUX_ARM64, WINDOWS_ARM64, "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]) {
    const details = targetDetails(target);
    assert.match(details.nodeSha256, /^[a-f0-9]{64}$/);
    assert.match(details.browserSha256, /^[a-f0-9]{64}$/);
  }
  assert.throws(() => targetDetails("../unknown"), /Unsupported/);
});

test("Windows ZIP extraction uses system bsdtar even when Git Bash tools are on PATH", () => {
  const calls = [];
  const filename = require.resolve("./browser-runtime.cjs");
  const systemRoot = "C:\\Windows";
  const sandbox = {
    __dirname: path.win32.dirname("D:\\Bodhi AI\\scripts\\browser-runtime.cjs"),
    module: { exports: {} },
    process: { platform: "win32", env: { SystemRoot: systemRoot, PATH: "C:\\Program Files\\Git\\usr\\bin" } },
    require(name) {
      if (name === "node:path") return path.win32;
      if (name === "node:fs") return { readFileSync: () => JSON.stringify(LOCK), mkdirSync() {} };
      if (name === "node:child_process") return { execFileSync: (program, args) => calls.push([program, ...args]) };
      return require(name);
    },
  };
  const implementation = fs.readFileSync(filename, "utf8");
  vm.runInNewContext(`${implementation}\nmodule.exports.extractZip = extractZip;`, sandbox, { filename });
  const { extractZip } = sandbox.module.exports;
  const destination = "D:\\Bodhi AI\\staged";
  for (const platform of ["win-arm64", "win-x64"]) {
    const archive = `D:\\Bodhi AI\\node-v24.21.0-${platform}.zip`;
    extractZip(archive, destination);
    assert.deepEqual(calls.pop(), [`${systemRoot}\\System32\\tar.exe`, "-xf", archive, "-C", destination]);
  }
  delete sandbox.process.env.SystemRoot;
  assert.throws(() => extractZip("archive.zip", destination), /absolute SystemRoot/);
  assert.deepEqual(calls, []);
});

test("browser executable architecture must match the bundle target", () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-browser-mach-test-"));
  try {
    const binary = path.join(directory, "browser");
    const header = Buffer.alloc(8);
    header.writeUInt32LE(0xfeedfacf, 0);
    header.writeUInt32LE(0x0100000c, 4);
    fs.writeFileSync(binary, header);
    assert.doesNotThrow(() => verifyArchitecture(binary, "aarch64-apple-darwin"));
    assert.throws(() => verifyArchitecture(binary, "x86_64-apple-darwin"), /does not contain/);
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

test("runtime inventory changes on tampering and rejects symlink escapes", { skip: process.platform === "win32" }, () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-browser-tree-test-"));
  const linkedRoot = `${directory}-link`;
  try {
    fs.writeFileSync(path.join(directory, "host.cjs"), "one");
    const first = treeHash(directory);
    fs.writeFileSync(path.join(directory, "host.cjs"), "two");
    assert.notEqual(treeHash(directory), first);
    fs.symlinkSync(path.join(directory, "host.cjs"), path.join(directory, "alias.cjs"));
    assert.throws(() => treeHash(directory), /symlink/);
    fs.symlinkSync(directory, linkedRoot, "dir");
    assert.throws(() => verifyRuntime(linkedRoot, "aarch64-apple-darwin"), /owned directory/);
  } finally {
    fs.rmSync(linkedRoot, { force: true });
    fs.rmSync(directory, { recursive: true });
  }
});

function executableHeader(target) {
  const arm64 = target.startsWith("aarch64-");
  if (target.includes("windows")) {
    const pe = Buffer.alloc(70);
    pe.write("MZ"); pe.writeUInt32LE(64, 60); pe.write("PE\x00\x00", 64);
    pe.writeUInt16LE(arm64 ? 0xaa64 : 0x8664, 68);
    return pe;
  }
  const elf = Buffer.alloc(20);
  elf.write("\x7fELF"); elf[4] = 2; elf[5] = 1; elf.writeUInt16LE(arm64 ? 0xb7 : 0x3e, 18);
  return elf;
}

function runtimeFixture(t, lock, target = "x86_64-unknown-linux-gnu") {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-browser-selected-lock-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const save = (name, data, mode = 0o644) => {
    const file = path.join(root, name); fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, data, { mode }); return file;
  };
  const paths = browserPaths(root, target, lock);
  const details = lock.targets[target];
  save(path.relative(root, paths.node), executableHeader(target), 0o755);
  save("node/LICENSE", "fixture license"); save("host.cjs", "fixture host");
  save(path.relative(root, paths.browser), executableHeader(details.browserTarget ?? target), 0o755);
  save("node_modules/playwright-core/package.json", JSON.stringify({ version: lock.playwrightCoreVersion }));
  save("node_modules/playwright-core/browsers.json", JSON.stringify({ browsers: [{ name: "chromium-headless-shell", revision: lock.chromiumRevision, browserVersion: lock.chromiumVersion }] }));
  const source = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-browser-selected-host-")); t.after(() => fs.rmSync(source, { recursive: true, force: true }));
  fs.writeFileSync(path.join(source, "host.cjs"), "fixture host"); fs.writeFileSync(path.join(source, "package-lock.json"), "fixture lock");
  const receipt = { schemaVersion: 1, target, nodeVersion: lock.nodeVersion, playwrightCoreVersion: lock.playwrightCoreVersion,
    chromiumVersion: lock.chromiumVersion, chromiumRevision: lock.chromiumRevision, hostSha256: sha256File(path.join(source, "host.cjs")),
    packageLockSha256: sha256File(path.join(source, "package-lock.json")), filesSha256: treeHash(root) };
  if ([LINUX_ARM64, WINDOWS_ARM64].includes(target)) {
    receipt.nodeArchiveSha256 = details.nodeSha256;
    receipt.browserArchiveSha256 = details.browserSha256;
  }
  const receiptPath = save("receipt.json", JSON.stringify(receipt));
  return { root, source, target, paths, receipt, receiptPath };
}

test("ARM64 runtime verification requires native Node and the declared browser architecture", t => {
  for (const target of [LINUX_ARM64, WINDOWS_ARM64]) {
    const fixture = runtimeFixture(t, LOCK, target);
    const { root, source, paths } = fixture;
    const x64 = target.replace("aarch64-", "x86_64-");
    assert.equal(verifyRuntime(root, target, source).browser, paths.browser);
    fs.writeFileSync(paths.node, executableHeader(x64));
    assert.throws(() => verifyRuntime(root, target, source), new RegExp(`the ${target} CPU architecture`));
    fs.writeFileSync(paths.node, executableHeader(target));
    const wrongBrowser = target === WINDOWS_ARM64 ? target : x64;
    fs.writeFileSync(paths.browser, executableHeader(wrongBrowser));
    const expectedBrowser = target === WINDOWS_ARM64 ? x64 : target;
    assert.throws(() => verifyRuntime(root, target, source), new RegExp(`the ${expectedBrowser} CPU architecture`));
  }
});

test("ARM64 runtimes bind both archive digests and restrict browser source and architecture overrides", t => {
  for (const target of [LINUX_ARM64, WINDOWS_ARM64]) {
    const fixture = runtimeFixture(t, LOCK, target);
    const verify = lock => verifyRuntime(fixture.root, target, fixture.source, lock);
    for (const archive of ["nodeSha256", "browserSha256"]) {
      const wrong = structuredClone(LOCK);
      wrong.targets[target][archive] = "f".repeat(64);
      assert.throws(() => verify(wrong), /locked archives/);
    }
    for (const field of ["nodeArchiveSha256", "browserArchiveSha256"]) {
      const receipt = { ...fixture.receipt };
      delete receipt[field];
      fs.writeFileSync(fixture.receiptPath, JSON.stringify(receipt));
      assert.throws(() => verify(LOCK), /locked archives/);
    }
  }
  const wrong = structuredClone(LOCK);
  wrong.targets[LINUX_ARM64].browserSource = "untrusted";
  assert.throws(() => targetDetails(LINUX_ARM64, wrong), /download source/);
  wrong.targets[LINUX_ARM64].browserSource = "playwright";
  wrong.chromiumRevision = "../escape";
  assert.throws(() => targetDetails(LINUX_ARM64, wrong), /download source/);
  wrong.targets["x86_64-unknown-linux-gnu"].browserTarget = LINUX_ARM64;
  assert.throws(() => targetDetails("x86_64-unknown-linux-gnu", wrong), /architecture override/);
});
test("C static verifier accepts selected S lock data without mutating C defaults or another S context", t => {
  const unchanged = JSON.stringify(LOCK), a = structuredClone(LOCK), b = structuredClone(LOCK);
  Object.assign(a, { nodeVersion: "99.0.1", playwrightCoreVersion: "99.1.1", chromiumVersion: "199.0.1", chromiumRevision: "9991" });
  Object.assign(b, { nodeVersion: "99.0.2", playwrightCoreVersion: "99.1.2", chromiumVersion: "199.0.2", chromiumRevision: "9992" });
  a.targets["x86_64-unknown-linux-gnu"].platform = "selected-a"; b.targets["x86_64-unknown-linux-gnu"].platform = "selected-b";
  const first = runtimeFixture(t, a), second = runtimeFixture(t, b), legacy = runtimeFixture(t, LOCK);
  for (const [fixture, selected] of [[first, a], [second, b], [first, a]]) assert.equal(verifyRuntime(fixture.root, fixture.target, fixture.source, selected).nodeVersion, selected.nodeVersion);
  assert.throws(() => verifyRuntime(first.root, first.target, first.source));
  assert.throws(() => verifyRuntime(first.root, first.target, first.source, b));
  assert.equal(verifyRuntime(legacy.root, legacy.target, legacy.source).nodeVersion, LOCK.nodeVersion);
  assert.equal(JSON.stringify(LOCK), unchanged);
});
test("selected browser lock refuses wrong version, unknown schema and escaping platform data", t => {
  const selected = structuredClone(LOCK), fixture = runtimeFixture(t, selected);
  const wrong = structuredClone(selected); wrong.nodeVersion = "0.0.0";
  assert.throws(() => verifyRuntime(fixture.root, fixture.target, fixture.source, wrong), /receipt/);
  wrong.schemaVersion = 2; assert.throws(() => verifyRuntime(fixture.root, fixture.target, fixture.source, wrong), /Unsupported/);
  wrong.schemaVersion = 1; wrong.targets[fixture.target].platform = "../outside";
  assert.throws(() => verifyRuntime(fixture.root, fixture.target, fixture.source, wrong), /platform directory/);
});

test("only split Apple Silicon CEF preserves the pinned Node.js Foundation executable", t => {
  const target = "aarch64-apple-darwin";
  const details = targetDetails(target);
  assert.match(details.nodeExecutableSha256, /^[a-f0-9]{64}$/);
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-split-node-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const node = path.join(root, "node", "node");
  const other = path.join(root, "other");
  fs.mkdirSync(path.dirname(node));
  for (const file of [node, other]) fs.writeFileSync(file, Buffer.from("cffaedfe", "hex"));
  const env = { APPLE_SIGNING_IDENTITY: "-", BODHI_NATIVE_CEF: "1" };
  const calls = [];
  const filename = require.resolve("./browser-runtime.cjs");
  const sandbox = {
    __dirname, Buffer, module: { exports: {} }, process: { platform: "darwin", env },
    require(name) {
      if (name === "node:child_process") {
        return { execFileSync: (program, args) => calls.push([program, ...args]) };
      }
      return require(name);
    },
  };
  vm.runInNewContext(fs.readFileSync(filename, "utf8") +
    "\nmodule.exports = { splitNode, verifyUpstreamNode, signNested };", sandbox, { filename });
  const { splitNode, verifyUpstreamNode, signNested } = sandbox.module.exports;
  assert.equal(splitNode(target), false);
  env.BODHI_CEF_SPLIT = "1";
  assert.equal(splitNode(target), true);
  assert.equal(splitNode("x86_64-apple-darwin"), false);
  delete env.BODHI_NATIVE_CEF;
  assert.equal(splitNode(target), false);
  env.BODHI_NATIVE_CEF = "1";
  assert.throws(() => verifyUpstreamNode(node, details), /pinned upstream Node/);
  assert.deepEqual(calls, []);
  verifyUpstreamNode(node, { nodeExecutableSha256: sha256File(node) });
  assert.match(calls.shift().join(" "), /codesign --verify --strict .*HX7739G8FX/);
  signNested(root, node);
  assert.deepEqual(calls, [["codesign", "--force", "--sign", "-", other]]);
  calls.length = 0;
  signNested(root);
  assert.ok(calls.some(args => args.at(-1) === node));
});
