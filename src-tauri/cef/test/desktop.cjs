const { spawn } = require("child_process"),
  http = require("http"),
  fs = require("fs"),
  os = require("os"),
  path = require("path"),
  assert = require("assert/strict"),
  { once } = require("events"),
  sleep = require("timers/promises").setTimeout;
const reader = require("readline").createInterface({ input: process.stdin });
async function command(op, args = {}) {
  console.log("fixture:" + JSON.stringify({ op, ...args }));
  assert.equal((await once(reader, "line"))[0], "true", op);
}
const root = path.resolve(__dirname, "../../../.."),
  port = process.env.BODHI_BACKEND_PORT,
  origin = "http://127.0.0.1:" + port;
const data = fs.realpathSync(process.env.CEF_TEST_DATA);
const standalone = Boolean(process.env.PROBE_HOST_DIR);
const runtime =
  process.env.PROBE_HOST_DIR ||
  path.resolve(__dirname, "../../browser-runtime");
const mode = process.env.PROBE_BROWSER_MODE || "shared";
assert(["shared", "clean"].includes(mode));
const clean = mode === "clean";
if (standalone) assert(!fs.existsSync(path.join(runtime, "chromium")));
function verifyProcesses() {
  const raw = require("child_process").execFileSync(
    "/bin/ps",
    ["-Ao", "pid,ppid,comm"],
    { encoding: "utf8" },
  );
  const lines = raw
    .split("\n")
    .map((row) => row.trim().match(/^(\d+)\s+(\d+)\s+(.+)$/))
    .filter(Boolean);
  const tree = new Set([process.ppid]);
  for (let n = 0; n < 8; n++)
    for (const [, id, parent] of lines) if (tree.has(+parent)) tree.add(+id);
  const programs = lines.filter(([, pid]) => tree.has(+pid)).map((m) => m[3]);
  const helpers = programs.filter((x) => x.includes("bodhi Helper")).length;
  const headless = programs.filter((x) => x.includes("headless-shell")).length;
  console.error("Process check", { helpers, headless });
  assert(helpers > 0);
  assert.equal(headless, 0);
}
let backend, base, report, childExit;
let page = 0;
const server = http.createServer(async (req, res) => {
  if (req.url === "/manual-test.txt") {
    res.setHeader("Content-Disposition", 'attachment; filename="manual-test.txt"');
    res.setHeader("Content-Type", "application/octet-stream");
    return res.end("verified-native-download");
  }
  if (req.url === "/manual") {
    res.setHeader("Content-Type", "text/html");
    return res.end('<a href="/manual-test.txt" style="position:absolute;left:10px;top:95px;width:220px;height:40px">Save fixture</a>');
  }
  if (req.url === "/report") {
    let result = "";
    for await (const s of req) result += s;
    report = JSON.parse(result);
    console.error("LOTUS", report);
    return res.end("ok");
  }
  if (req.url === "/auth")
    return res.end(
      req.headers.cookie?.includes("test=synthetic")
        ? "server-yes"
        : "server-no",
    );
  res.setHeader("content-type", "text/html;charset=utf-8");
  res.end(`<!doctype html><title>Native CEF QA</title><style>body{font:16px system-ui}button,input{position:absolute;left:10px;width:220px;height:40px;box-sizing:border-box}</style>
 <p id="extension">waiting</p><div id="size"></div><button id="human" style="top:95px">手动点击</button><input id="answer" style="top:155px"><button id="agent" style="top:210px">Agent</button><div id="trace" style="margin-top:225px">document-${++page}</div><div id="cookie"></div><script>
 const out=document.querySelector('#trace');human.onclick=e=>out.textContent+=' manual-'+e.isTrusted;agent.onclick=e=>out.textContent+=' agent-'+e.isTrusted+' '+answer.value;
 const measure=()=>document.querySelector('#size').textContent=innerWidth+' × '+innerHeight+' @ '+devicePixelRatio;measure();onresize=measure;
 setInterval(async()=>{document.querySelector('#cookie').textContent=await(await fetch('/auth')).text()+' visible-'+!!document.cookie},300)
 </script>`);
});
async function api(s, method = "GET", body) {
  const r = await fetch(origin + "/api/v1" + s, {
    method,
    headers: { "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(40000),
  });
  if (r.ok && s.endsWith("/screenshot"))
    return Buffer.from(await r.arrayBuffer());
  const t = await r.text();
  if (!r.ok) throw Error(s + " " + r.status + " " + t.slice(0, 550));
  return t ? JSON.parse(t) : {};
}
async function run() {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const url = "http://127.0.0.1:" + server.address().port + "/";
  assert(!(await fetch(origin).catch(() => null)), "use a free test port");
  const log = fs.openSync(data + "/backend.log", "w");
  backend = spawn(
    process.env.PROBE_BAMBOO ||
      path.resolve(__dirname, "../../binaries/bamboo-aarch64-apple-darwin"),
    [
      "serve",
      "--workers",
      "2",
      "--bind",
      "127.0.0.1",
      "--port",
      port,
      "--data-dir",
      data,
      "--static-dir",
      root + "/lotus-next/dist",
    ],
    {
      cwd: data,
      env: {
        PATH: process.env.PATH,
        HOME: data,
        TMPDIR: os.tmpdir(),
        BAMBOO_PLUGIN_OFFLINE: "1",
        BAMBOO_DATA_DIR: data,
        BAMBOO_BROWSER_HOST_SCRIPT: runtime + "/host.cjs",
        BAMBOO_BROWSER_NODE: standalone
          ? process.execPath
          : runtime + "/node/node",
        PLAYWRIGHT_BROWSERS_PATH: data + "/empty",
        BAMBOO_BROWSER_EXECUTABLE:
          runtime +
          "/chromium/chrome-headless-shell-mac-arm64/chrome-headless-shell",
        BODHI_CEF_TOKEN: process.env.BODHI_CEF_TOKEN,
        BODHI_CEF_SOCKET: process.env.BODHI_CEF_SOCKET,
      },
      stdio: ["ignore", log, log],
    },
  );
  childExit = once(backend, "exit");
  for (let i = 0; i < 100; i++) {
    assert.equal(backend.exitCode, null);
    if (await fetch(origin + "/api/v1/health").catch(() => null)) break;
    await sleep(300);
  }
  const session = (await api("/sessions", "POST", {})).session.id;
  base = "/browser/sessions/" + session;
  const first = await api(base, "PUT", { profile_mode: mode });
  console.error("open", Object.keys(first));
  const state = await api(base + "/navigate", "POST", {
    url,
    expected_epoch: first.page_epoch,
  });
  const id = state.native_view_id;
  console.error("navigate", id, state.viewport);
  assert(id);
  await command("open");
  await sleep(1750);
  await command("drive", { session, report: url + "report" });
  for (let i = 0; i < 210 && !report; i++) await sleep(100);
  assert(report?.ok);
  assert.equal(report.tabId, state.active_tab_id);
  console.error(
    "before click",
    (await api(base + "/dom")).snapshot.slice(0, 320),
  );
  await command("click", { id });
  await sleep(350);
  const dom = async () => (await api(base + "/dom")).snapshot;
  const initial = await dom();
  console.error("INITIAL", initial.slice(0, 600));
  assert(initial.includes("manual-true"));
  if (!clean) await command("cookies", { id });
  await sleep(600);
  const input = async (args) =>
    api(base + "/input", "POST", {
      ...args,
      expected_epoch: (await api(base)).page_epoch,
    });
  await input({ kind: "click", x: 65, y: 175 });
  await input({ kind: "type", text: "同页验证 42" });
  await input({ kind: "click", x: 65, y: 230 });
  await sleep(500);
  await command("click", { id });
  await sleep(300);
  const final = await dom();
  console.error("FINAL", final.slice(0, 600));
  assert(final.includes("manual-true agent-true 同页验证 42 manual-true"));
  assert(
    final.includes(
      clean ? "server-no visible-false" : "server-yes visible-false",
    ),
  );
  assert.equal(final.includes("内容脚本与后台已连接"), !clean);
  if (standalone) {
    verifyProcesses();
    const mount = path.join(data, "browser-storage-v1/mounted");
    const key = require("crypto").createHash("sha256")
      .update("bamboo-browser-shared-account-v1\0").digest("hex");
    const profile = path.join(mount, "profiles", key, "BodhiCEF", "Default");
    assert.equal(fs.statSync(profile).dev, fs.statSync(mount).dev);
    assert.notEqual(fs.statSync(profile).dev, fs.statSync(data).dev);
    assert(!fs.existsSync(path.join(data, ".bodhi-kernel/BodhiCEF/profile")));
    const volume = fs.statfsSync(profile);
    assert.equal(volume.bsize * volume.blocks, 402653184);
    console.error("CEF profile on bounded APFS", volume.blocks * volume.bsize);
    const active = await api(base);
    assert.equal(active.frame_seq, 0, "native view should not need JPEG");
    // The remote viewer renews its lease after a 204 long-poll timeout.
    const signal = AbortSignal.timeout(12000);
    let image;
    do {
      image = await fetch(origin + "/api/v1" + base + "/frame?after=0&wait_ms=2000", {signal});
    } while (image.status === 204 && !signal.aborted);
    const bytes = (await image.arrayBuffer()).byteLength;
    console.error("Remote frame", image.status, bytes);
    assert.equal(image.status, 200);
    assert.match(image.headers.get("content-type"), /^image\/jpeg/);
    assert(bytes > 100);
  }
  assert.equal((await api(base)).native_view_id, id);
  const shot = await api(base + "/screenshot");
  assert(shot.length > 1024);
  assert(
    final.includes(
      report.rect.width + " × " + report.rect.height + " @ " + report.dpr,
    ),
  );
  const second = await api(base + "/tabs", "POST", {
    url,
    expected_epoch: (await api(base)).page_epoch,
  });
  assert.notEqual(second.native_view_id, id);
  const restored = await api(base + "/tabs/close", "POST", {
    tab_id: second.active_tab_id,
    expected_epoch: second.page_epoch,
  });
  assert.equal(restored.native_view_id, id);
  assert((await dom()).includes("同页验证 42"));
  if (standalone) {
    const download = path.join(data, "manual-test.txt");
    assert(!fs.existsSync(download));
    await api(base + "/navigate", "POST", {
      url: url + "manual",
      expected_epoch: (await api(base)).page_epoch,
    });
    for (let n = 0; n < 50 && !(await dom()).includes("Save fixture"); n++) await sleep(100);
    assert((await dom()).includes("Save fixture"));
    await command("click", { id });
    for (let n = 0; n < 120 && !fs.existsSync(download); n++) await sleep(100);
    assert.equal(fs.readFileSync(download, "utf8"), "verified-native-download");
    console.error("Native download verified", mode);
  }
  console.error("FULL PASS", mode);
}
run()
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(async () => {
    if (base) await api(base, "DELETE").catch(() => {});
    if (backend && backend.exitCode == null) {
      backend.kill("SIGTERM");
      const t = setTimeout(() => backend.kill("SIGKILL"), 9000);
      await childExit;
      clearTimeout(t);
    }
    server.closeAllConnections();
    server.close();
    reader.close();
    process.stdin.unref();
    // CEF holds the APFS profile past Host exit. Rust cleans up after CefShutdown.
    if (process.exitCode) console.error("Test logs", data);
    process.exit(process.exitCode || 0);
  });
