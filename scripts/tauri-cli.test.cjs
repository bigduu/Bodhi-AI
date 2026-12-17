const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { appImageTarget } = require("./tauri-build.cjs");

const linuxArm = "aarch64-unknown-linux-gnu";
const linuxX64 = "x86_64-unknown-linux-gnu";
const releaseEnvironment = (target) => ({ BAMBOO_SIDECAR_SOURCE: "release", BAMBOO_SIDECAR_TARGET: target });

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-tauri-cli-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.mkdirSync(path.join(root, "scripts"));
  fs.copyFileSync(path.join(__dirname, "../package.json"), path.join(root, "package.json"));
  fs.copyFileSync(path.join(__dirname, "tauri.cjs"), path.join(root, "scripts/tauri.cjs"));
  fs.writeFileSync(path.join(root,"scripts/cef-bundle.cjs"), "exports.prepareBundle = () => {};");
  fs.copyFileSync(path.join(__dirname, "tauri-build.cjs"), path.join(root, "scripts/tauri-build.cjs"));
  fs.copyFileSync(path.join(__dirname, "rpm-longarchivesize.cjs"), path.join(root, "scripts/rpm-longarchivesize.cjs"));
  const observed = path.join(root, "observed.json");
  const record = (entry, args) => `require('node:fs').writeFileSync(${JSON.stringify(observed)}, JSON.stringify({entry:${JSON.stringify(entry)},args:${args}})); process.exitCode=Number(process.env.BODHI_TEST_EXIT_CODE || 0);`;
  fs.writeFileSync(path.join(root, "scripts/tauri-dev.cjs"), `exports.runDevCommand=(args)=>{${record("owned-development", "args")}};`);
  const cli = path.join(root, "node_modules/@tauri-apps/cli/tauri.js");
  fs.mkdirSync(path.dirname(cli), { recursive: true });
  fs.writeFileSync(cli, record("official-cli", "process.argv.slice(2)"));
  const releaseEnv = "({ PATCHELF: process.env.PATCHELF, NO_STRIP: process.env.NO_STRIP })";
  fs.appendFileSync(cli, `require('node:fs').writeFileSync(${JSON.stringify(path.join(root, "environment.json"))}, JSON.stringify(${releaseEnv}));`);
  return { root, observed };
}

function invoke(f, args, env = {}) {
  const result = spawnSync(process.execPath, args, {
    cwd: f.root, env: { ...process.env, ...env }, encoding: "utf8", timeout: 10_000,
  });
  assert.ifError(result.error);
  return { result, observed: JSON.parse(fs.readFileSync(f.observed, "utf8")) };
}

test("development dispatch retains native options and literal cargo/application arguments", (t) => {
  const f = fixture(t);
  const args = ["--release", "--", "--", "a path with spaces", "$(literal)"];
  for (const global of [[], ["--verbose"], ["-vv"]]) {
    const { result, observed } = invoke(f, ["scripts/tauri.cjs", ...global, "dev", ...args]);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(observed, { entry: "owned-development", args: [...global, ...args] });
  }
});

test("non-development commands retain official CLI arguments and failure status", (t) => {
  const f = fixture(t);
  for (const args of [["build", "--debug"], ["info"], ["--help"], ["--version"], ["plugin", "add", "dev"]]) {
    const { result, observed } = invoke(f, ["scripts/tauri.cjs", ...args], { BODHI_TEST_EXIT_CODE: "7" });
    assert.equal(result.status, 7, result.stderr);
    assert.deepEqual(observed, { entry: "official-cli", args });
  }
});

test("both npm spellings reach owned development with the same native arguments", {
  skip: !process.env.npm_execpath && "Run npm run test:build to exercise npm argument forwarding.",
}, (t) => {
  const f = fixture(t);
  const args = ["--release", "--", "--", "a path with spaces"];
  for (const command of [["tauri", "dev", "--", ...args], ["tauri:dev", "--", ...args]]) {
    const { result, observed } = invoke(f, [process.env.npm_execpath, "run", "--silent", ...command]);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(observed, { entry: "owned-development", args });
  }
});

test("npm tauri build keeps the official CLI and development failures remain failures", {
  skip: !process.env.npm_execpath && "Run npm run test:build to exercise npm exit status forwarding.",
}, (t) => {
  const f = fixture(t);
  const { result, observed } = invoke(f, [process.env.npm_execpath, "run", "--silent", "tauri", "--", "build", "--debug"], { BODHI_TEST_EXIT_CODE: "9" });
  assert.equal(result.status, 9, result.stderr);
  assert.deepEqual(observed, { entry: "official-cli", args: ["build", "--debug"] });
  for (const command of [["tauri", "dev"], ["tauri:dev"]]) {
    const failure = invoke(f, [process.env.npm_execpath, "run", "--silent", ...command], { BODHI_TEST_EXIT_CODE: "8" });
    assert.equal(failure.result.status, 8, failure.result.stderr);
    assert.equal(failure.observed.entry, "owned-development");
  }
});

test("only explicit matching Linux release AppImage bundles enable runtime byte preservation", () => {
  for (const target of [linuxArm, linuxX64]) {
    const env = releaseEnvironment(target);
    for (const args of [
      ["--target", target, "--bundles", "appimage,deb,rpm", "--verbose"],
      [`--target=${target}`, "--bundles=deb,appimage"],
      ["-t", target, "-b", "deb", "appimage", "-b", "rpm"],
      [`-t${target}`, "-bappimage", "--", "--profile=production"],
      [`-t=${target}`, "-b=deb,appimage"],
    ]) assert.equal(appImageTarget(args, env, "linux"), target);

    const appImage = ["--target", target, "--bundles", "appimage"];
    for (const args of [
      [],
      ["--target", target],
      ["--target", target, "--bundles", "deb,rpm"],
      ["--target", target, "--bundles", "appimage-extra"],
      ["--target", target, "--config", "appimage", "--bundles", "deb"],
      ["--target", target, "--bundles", "deb", "--", "--bundles", "appimage"],
      [...appImage, "--no-bundle"],
      [...appImage, "--debug"],
      [...appImage, "-dv"],
      [...appImage, "--help"],
      [...appImage, "-V"],
      [...appImage, "--target", target],
    ]) assert.equal(appImageTarget(args, env, "linux"), undefined);
    assert.equal(appImageTarget(appImage, { ...env, BAMBOO_SIDECAR_SOURCE: "local" }, "linux"), undefined);
    assert.equal(appImageTarget(appImage, { ...env, BAMBOO_SIDECAR_TARGET: "unmatched" }, "linux"), undefined);
    for (const platform of ["darwin", "win32"]) assert.equal(appImageTarget(appImage, env, platform), undefined);
  }
});

test("npm tauri:build forwards exact arguments and status outside Linux AppImage release", {
  skip: !process.env.npm_execpath && "Run npm run test:build to exercise npm argument forwarding.",
}, (t) => {
  const f = fixture(t);
  const args = ["--target", linuxX64, "--bundles", "deb,rpm", "--verbose", "--", "a path with spaces", "$(literal)"];
  const env = { ...releaseEnvironment(linuxX64), BODHI_TEST_EXIT_CODE: "11", PATCHELF: "existing-patchelf", NO_STRIP: "existing-no-strip" };
  const { result, observed } = invoke(f, [process.env.npm_execpath, "run", "--silent", "tauri:build", "--", ...args], env);
  assert.equal(result.status, 11, result.stderr);
  assert.deepEqual(observed, { entry: "official-cli", args: ["build", ...args] });
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(f.root, "environment.json"), "utf8")), {
    PATCHELF: env.PATCHELF,
    NO_STRIP: env.NO_STRIP,
  });
});

test("the Linux AppImage release entrypoint supplies the wrapper to the locally installed CLI", {
  skip: process.platform !== "linux" || !fs.existsSync("/usr/bin/patchelf") || !process.env.npm_execpath,
}, (t) => {
  const f = fixture(t);
  const wrapper = path.join(f.root, "scripts/appimage-patchelf.sh");
  fs.copyFileSync(path.join(__dirname, "appimage-patchelf.sh"), wrapper);
  fs.chmodSync(wrapper, 0o755);
  const args = ["--target", linuxArm, "--bundles", "appimage,deb", "--verbose"];
  const { result, observed } = invoke(f, [process.env.npm_execpath, "run", "--silent", "tauri:build", "--", ...args], releaseEnvironment(linuxArm));
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(observed, { entry: "official-cli", args: ["build", ...args] });
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(f.root, "environment.json"), "utf8")), { PATCHELF: wrapper, NO_STRIP: "1" });
});

test("patchelf preserves only the exact staged sidecar and browser runtime paths", {
  skip: process.platform !== "linux" || !fs.existsSync("/usr/bin/patchelf"),
}, (t) => {
  const f = fixture(t);
  const parent = path.join(f.root, "bundle", "appimage");
  const appDir = path.join(parent, "Bodhi AI.AppDir");
  const runtime = "usr/lib/Bodhi AI/browser-runtime";
  const preserved = ["usr/bin/bamboo", `${runtime}/node/node`, `${runtime}/chromium/libEGL.so`];
  const mutable = ["usr/bin/bodhi", "usr/lib/libGTK-fixture.so", `${runtime}-neighbor/libEGL.so`];
  const input = fs.readFileSync("/bin/true");
  for (const relative of [...preserved, ...mutable]) {
    const file = path.join(appDir, relative);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, input);
  }
  fs.symlinkSync(path.join(appDir, preserved[0]), path.join(appDir, "usr/bin/bamboo-link"));
  fs.symlinkSync(parent, path.join(f.root, "appimage-link"));
  const output = path.join(f.root, "appimage-link", "Bodhi AI_0.0.0_aarch64.AppImage");
  const patch = (args, selected = output) => spawnSync(path.join(__dirname, "appimage-patchelf.sh"), args, {
    env: { ...process.env, OUTPUT: selected }, encoding: "utf8",
  });
  for (const relative of [...preserved, ...mutable, "usr/bin/bamboo-link"]) {
    const file = path.join(appDir, relative);
    const result = patch(["--set-rpath", "$ORIGIN/../lib", file]);
    assert.equal(result.status, 0, result.stderr);
    const unchanged = preserved.includes(relative) || relative === "usr/bin/bamboo-link";
    assert.equal(fs.readFileSync(file).equals(input), unchanged, relative);
    if (!unchanged) assert.equal(patch(["--print-rpath", file]).stdout.trim(), "$ORIGIN/../lib");
  }
  const locked = path.join(appDir, preserved[0]);
  for (const invalid of ["", "Bodhi AI_0.0.0_aarch64.AppImage", path.join(parent, "unrelated.AppImage")]) {
    const failure = patch(["--set-rpath", "$ORIGIN", locked], invalid);
    assert.equal(failure.status, 1);
    assert.match(failure.stderr, /Expected the Bodhi AppImage output path from Tauri/);
  }
  assert.equal(patch(["--remove-rpath", locked]).status, 1);
  assert.ok(fs.readFileSync(locked).equals(input));
});

test("tauri:build records LONGARCHIVESIZE only after the linux rpm bundle succeeds", (t) => {
  const { addLongArchiveSize } = require("./rpm-longarchivesize.cjs");
  const source = fs.readFileSync(path.join(__dirname, "tests/fixtures/rpm-rs-no-longarchivesize.rpm"));
  const place = (f, target) => {
    const file = path.join(f.root, "target", target, "release", "bundle", "rpm", "Bodhi AI-0.0.0-1.rpm");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.copyFileSync(path.join(__dirname, "tests/fixtures/rpm-rs-no-longarchivesize.rpm"), file);
    return file;
  };
  const failed = fixture(t);
  const failedRpm = place(failed, linuxX64);
  const failedOther = place(failed, linuxArm);
  const failedBytes = fs.readFileSync(failedRpm);
  const failedOtherBytes = fs.readFileSync(failedOther);
  const failure = invoke(failed, ["scripts/tauri-build.cjs", "build", "--target", linuxX64, "--bundles", "appimage,deb,rpm"], { BODHI_TEST_EXIT_CODE: "4" });
  assert.equal(failure.result.status, 4, failure.result.stderr);
  assert.ok(fs.readFileSync(failedRpm).equals(failedBytes));
  assert.ok(fs.readFileSync(failedOther).equals(failedOtherBytes));

  const succeeded = fixture(t);
  fs.mkdirSync(path.join(succeeded.root, "src-tauri"));
  fs.appendFileSync(path.join(succeeded.root, "node_modules/@tauri-apps/cli/tauri.js"), '\nprocess.chdir("src-tauri");\n');
  const rpm = place(succeeded, linuxX64);
  const other = place(succeeded, linuxArm);
  const otherBytes = fs.readFileSync(other);
  const success = invoke(succeeded, ["scripts/tauri-build.cjs", "build", "--target", linuxX64, "--bundles", "deb,rpm"], releaseEnvironment(linuxX64));
  assert.equal(success.result.status, 0, success.result.stderr);
  assert.ok(fs.readFileSync(rpm).equals(addLongArchiveSize(source)));
  assert.ok(fs.readFileSync(other).equals(otherBytes));
  assert.match(success.result.stdout, /RPM longarchivesize: recorded 568 uncompressed payload bytes/);

  const explicit = fixture(t);
  fs.appendFileSync(path.join(explicit.root, "node_modules/@tauri-apps/cli/tauri.js"), "\nprocess.exit(0);\n");
  const explicitRpm = place(explicit, linuxArm);
  const explicitRun = invoke(explicit, ["scripts/tauri-build.cjs", "build", "--target", linuxArm, "--bundles", "rpm"]);
  assert.equal(explicitRun.result.status, 0, explicitRun.result.stderr);
  assert.ok(fs.readFileSync(explicitRpm).equals(addLongArchiveSize(source)));
});

test("tauri:build requires the requested Linux release RPM in the workspace output", (t) => {
  const f = fixture(t);
  const nested = path.join(f.root, "src-tauri", "target", linuxArm, "release", "bundle", "rpm");
  fs.mkdirSync(nested, { recursive: true });
  const misplaced = path.join(nested, "Bodhi AI-0.0.0-1.aarch64.rpm");
  const original = fs.readFileSync(path.join(__dirname, "tests/fixtures/rpm-rs-no-longarchivesize.rpm"));
  fs.writeFileSync(misplaced, original);
  const { result } = invoke(f, ["scripts/tauri-build.cjs", "build", "--target", linuxArm, "--bundles", "rpm"], releaseEnvironment(linuxArm));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Missing required Linux release RPM/);
  assert.deepEqual(fs.readFileSync(misplaced), original);
});

test("native CEF is packaged only on matching Apple Silicon bundle builds", () => {
  const { cefConfig } = require("./cef-bundle.cjs");
  for (const args of [["--target", "x86_64-apple-darwin"], ["-t=universal-apple-darwin"], ["--no-bundle"], ["--help"]]) {
    assert.equal(cefConfig(args, "darwin", "arm64"), undefined);
  }
  assert.equal(cefConfig([], "darwin", "x64"), undefined);
  assert.equal(cefConfig([], "linux", "arm64"), undefined);
  for (const env of [{}, { BAMBOO_SIDECAR_SOURCE: "release" }, { BAMBOO_SIDECAR_SOURCE: "none" }]) {
    assert.equal(cefConfig([], "darwin", "arm64", env), undefined);
  }
  const local = { BAMBOO_SIDECAR_SOURCE: "local" };
  assert.equal(cefConfig(["--target", "x86_64-apple-darwin"], "darwin", "arm64", local), undefined);
  const files = cefConfig(["--target=aarch64-apple-darwin"], "darwin", "arm64", local).bundle.macOS.files;
  assert.equal(Object.keys(files).filter(name => name.endsWith(".app")).length, 5);
  assert.ok(files["Frameworks/Chromium Embedded Framework.framework"]);
  assert.ok(files["Resources/CEF/LICENSE.txt"]);
});

test("thin DMG stays separate from signed CEF installer input", () => {
  const { cefConfig } = require("./cef-bundle.cjs");
  const args = ["--features", "thin-shell", "--config", "src-tauri/tauri.thin.conf.json"];
  assert.equal(cefConfig(args, "darwin", "arm64", {}), undefined);
  assert.ok(cefConfig(args, "darwin", "arm64", { BODHI_CEF_SPLIT: "1" }));
  assert.equal(cefConfig(args, "linux", "arm64", { BODHI_CEF_SPLIT: "1" }), undefined);
});

test("Tauri bundles only the desktop binary and leaves the CEF installer opt-in", () => {
  const root = path.join(__dirname, "../src-tauri");
  const manifest = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8");
  assert.ok(fs.existsSync(path.join(root, "src/main.rs")));
  assert.doesNotMatch(manifest, /^\s*\[\[bin\]\]/m);
  assert.equal(fs.existsSync(path.join(root, "src/bin")), false);
  assert.match(manifest, /\[\[example\]\]\s+name = "bodhi-runtime"\s+path = "installer\/main.rs"\s+required-features = \["cef-installer"\]/);
});
