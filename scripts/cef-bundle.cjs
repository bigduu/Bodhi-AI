"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

function isThin(args) {
  return args.some(a => a.includes("thin-shell") || a.includes("tauri.thin.conf.json"));
}

function cefConfig(args, platform = process.platform, arch = process.arch, env = process.env) {
  // The existing thin DMG channel forbids *all* runtime files. Generate a
  // signed intermediate for the split installer only on an explicit build.
  // Published sidecars predate the native protocol. The local assembly
  // supplies the matching Host and executable together.
  if (isThin(args) ? env.BODHI_CEF_SPLIT !== "1" : env.BAMBOO_SIDECAR_SOURCE !== "local") return;
  if (platform !== "darwin" || arch !== "arm64") return;
  let target;
  for (const [i, arg] of args.entries()) {
    if (arg === "--") break;
    if (["--no-bundle", "--help", "-h", "-V", "--version"].includes(arg)) return;
    if (arg === "--target" || arg === "-t") target = args[i + 1];
    if (/^(--target|-t)=/.test(arg)) target = arg.split("=")[1];
    if (/^-t[^=]/.test(arg)) target = arg.slice(2);
  }
  if (target && target !== "aarch64-apple-darwin") return;
  const files = {};
  for (const name of ["Chromium Embedded Framework.framework", ...["", " (Alerts)", " (GPU)", " (Plugin)", " (Renderer)"].map(s => "bodhi Helper" + s + ".app")]) {
    files["Frameworks/" + name] = "cef/Frameworks/" + name;
  }
  for (const name of ["CREDITS.html", "LICENSE.txt"]) files["Resources/CEF/" + name] = "cef/cef/" + name;
  return { bundle: { macOS: { files } } };
}

function prepareBundle(args) {
  const config = cefConfig(args);
  if (!config) return;
  execFileSync("bash", [path.resolve(__dirname, "../src-tauri/cef/prepare.sh")], { stdio: "inherit" });
  // Tauri copies macOS.files as resources. Sign nested code from the inside out
  // before Tauri seals the enclosing app. Stage outside synced directories.
  const stage = fs.mkdtempSync(path.join(os.tmpdir(), "bodhi-bundle-"));
  process.on("exit", () => fs.rmSync(stage, { recursive: true, force: true }));
  const identity = process.env.APPLE_SIGNING_IDENTITY ?? require("../src-tauri/tauri.conf.json").bundle.macOS.signingIdentity;
  if (identity === "-") config.bundle.macOS.entitlements = "cef/adhoc.plist";
  const sign = (file, executable = file) => {
    const args = ["--force", "--sign", identity || "-"];
    if (identity && identity !== "-") {
      args.push("--options", "runtime", "--timestamp");
      if (file.endsWith(".app")) args.push("--entitlements", path.resolve(__dirname, "../src-tauri/browser-runtime-entitlements.plist"));
    }
    execFileSync("/usr/bin/codesign", [...args, file]);
    if (process.env.BODHI_CEF_PREVIOUS_APP) {
      const relative = path.join("Frameworks", path.relative(stage, executable));
      require("./cef-signed-input.cjs").reuseSignature(executable, relative);
      execFileSync("/usr/bin/codesign", ["--verify", "--strict", "--deep", file]);
    }
  };
  for (const [destination, source] of Object.entries(config.bundle.macOS.files)) {
    if (!destination.startsWith("Frameworks/")) continue;
    const copy = path.join(stage, path.basename(source));
    execFileSync("/bin/cp", ["-RX", path.resolve(__dirname, "../src-tauri", source), copy]);
    if (copy.endsWith(".framework")) {
      const libraries = path.join(copy, "Libraries");
      for (const lib of fs.readdirSync(libraries)) if (lib.endsWith(".dylib")) sign(path.join(libraries, lib));
    }
    const main = copy.endsWith(".framework")
      ? path.join(copy, path.basename(copy, ".framework"))
      : path.join(copy, "Contents/MacOS", path.basename(copy, ".app"));
    sign(copy, main);
    config.bundle.macOS.files[destination] = copy;
  }
  process.env.BODHI_NATIVE_CEF = "1";
  delete process.env.BODHI_CEF_FIXTURE;
  if (isThin(args)) {
    // The thin desktop still downloads Bamboo/Lotus independently. Its CEF
    // control adapter travels with the signed desktop, split before delivery.
    execFileSync(process.execPath, [path.join(__dirname, "browser-runtime.cjs"), "aarch64-apple-darwin"], { stdio: "inherit" });
    config.bundle.macOS.files["Resources/browser-runtime"] = "browser-runtime";
  }
  const end = process.argv.indexOf("--");
  process.argv.splice(end < 0 ? process.argv.length : end, 0, "--config", JSON.stringify(config));
}

module.exports = { cefConfig, prepareBundle };
