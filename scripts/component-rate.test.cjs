"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const splash = path.join(__dirname, "../bodhi-splash");
const script = fs.readFileSync(path.join(splash, "i18n.js"), "utf8");
const MiB = 1024 ** 2;
async function meter(locale = "en-US") {
  const messages = JSON.parse(fs.readFileSync(path.join(splash, "locales", locale + ".json")));
  const window = { __TAURI_INTERNALS__: { invoke: async () => ({ locale, messages }) } };
  let clock = 0;
  vm.runInNewContext(script, {
    window, performance: { now: () => clock }, document: { documentElement: {}, querySelectorAll: () => [] },
  });
  await window.bodhiI18n.sync(locale);
  return (time, received, overrides) => {
    clock = time;
    return window.bodhiI18n.transferText(received == null ? null : {
      file: "Bamboo", source: "npm", received: received * MiB, total: 100 * MiB, ...overrides,
    });
  };
}

test("a resumed transfer measures only new bytes and drops estimates on completion", async () => {
  const render = await meter();
  assert.doesNotMatch(render(0, 80), /\/s/);
  assert.doesNotMatch(render(600, 82), /\/s/);
  assert.match(render(2000, 84), /2 MiB\/s · About 8 sec left/);
  assert.doesNotMatch(render(2800, 100), /\/s/);
  assert.doesNotMatch(render(3400, 12), /\/s/);
});

test("a new file, source, total, restart, stall or hidden meter clears history", async () => {
  for (const change of [{ file: "Lotus" }, { source: "github" }, { total: 60 * MiB }]) {
    const render = await meter();
    render(0, 2);
    assert.doesNotMatch(render(1500, 4, change), /\/s/);
  }
  const render = await meter();
  render(0, 10);
  assert.doesNotMatch(render(1200, 1), /\/s/);
  assert.match(render(2400, 4), /2.5 MiB\/s/);
  assert.doesNotMatch(render(7500, 4), /\/s/);
  assert.equal(render(8000, null), "");
  assert.doesNotMatch(render(9400, 8), /\/s/);
  render(10000, 10, { total: 0 });
  assert.match(render(11000, 11, { total: 0 }), /1 MiB\/s$/);
});

test("each language renders a localized estimate for long transfers", async () => {
  for (const name of fs.readdirSync(path.join(splash, "locales")).filter(n => n.endsWith(".json"))) {
    const render = await meter(name.slice(0, -5));
    render(0, 0);
    const value = render(2000, 2);
    assert.match(value, /MiB\/s · .*2/);
    assert.doesNotMatch(value, /progress\.remaining|\{time\}/);
  }
});

test("the Alibaba Cloud preset and transfer label agree in every locale", async () => {
  const html = fs.readFileSync(path.join(splash, "component-updates.html"), "utf8");
  assert.match(html, /value="npm-mirror" data-i18n="source\.npm-mirror"/);
  for (const name of fs.readdirSync(path.join(splash, "locales")).filter(n => n.endsWith(".json"))) {
    const messages = JSON.parse(fs.readFileSync(path.join(splash, "locales", name)));
    const label = messages["source.npm-mirror"];
    assert.match(label, /npmmirror/);
    assert.ok(messages["source.autoHint"].includes(label));
    const render = await meter(name.slice(0, -5));
    assert.ok(render(0, 1, { source: "npm-mirror" }).includes(label));
    assert.match(render(1000, 2, { source: "npm" }), / · npm · /);
  }
});
