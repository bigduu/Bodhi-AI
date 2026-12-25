"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../bodhi-splash/component-updates.js"), "utf8");

function panel(invoke) {
  const document = {
    querySelectorAll: () => [],
    addEventListener() {},
    getElementById: () => ({ addEventListener() {} }),
    createElement: () => ({}),
  };
  const window = {
    __TAURI_INTERNALS__: { invoke },
    bodhiI18n: { sync: () => new Promise(() => {}), text: key => key },
  };
  const context = vm.createContext({ document, window });
  vm.runInContext(source, context);
  const parts = new Map();
  const part = name => {
    if (!parts.has(name)) parts.set(name, {
      children: [],
      replaceChildren() { this.children = []; },
      append(child) { this.children.push(child); },
    });
    return parts.get(name);
  };
  const view = { kind: "lotus", part };
  function select(identity, changes = []) {
    const offer = { kind: "lotus", sequence: 2, identity, changes: { lotus: changes } };
    context.snapshot = { offers: [offer], active: {} };
    vm.runInContext("currentSnapshot = snapshot", context);
    part("offer").value = context.offerKey(offer);
    context.renderNotes(view, offer, {});
  }
  return {
    part, select,
    expand() {
      part("notes").open = true;
      return context.loadNotes(view);
    },
    lines() { return part("changes").children.map(item => item.textContent); },
  };
}

test("polling never loads notes, and a late comparison cannot replace a new selection", async () => {
  let finish;
  let calls = 0;
  const ui = panel((command, args) => {
    assert.equal(command, "component_release_notes");
    assert.equal(args.identity, "first");
    calls++;
    return new Promise(resolve => { finish = resolve; });
  });
  ui.select("first");
  assert.equal(calls, 0);
  const pending = ui.expand();
  ui.select("first");
  await ui.expand();
  assert.equal(calls, 1);
  ui.select("second", ["<b>Catalog note</b>"]);
  assert.equal(ui.part("notes").open, false);
  finish({ changes: ["Old release"] });
  await pending;
  await ui.expand();
  assert.equal(calls, 1);
  assert.deepEqual(ui.lines(), ["<b>Catalog note</b>"]);
});

test("failed comparisons keep the link, retry on reopen and reuse a successful result", async () => {
  let calls = 0;
  const ui = panel(async () => ({
    changes: ++calls === 1 ? [] : ["New release"],
    comparison: "https://github.com/bigduu/lotus-next/compare/a...b",
    total: calls === 1 ? null : 50,
  }));
  ui.select("lotus");
  await ui.expand();
  assert.equal(ui.part("notes-status").textContent, "updates.notesUnavailable");
  assert.equal(ui.part("copy-comparison").hidden, false);
  await ui.expand();
  await ui.expand();
  assert.equal(calls, 2);
  assert.deepEqual(ui.lines(), ["New release"]);
  assert.equal(ui.part("notes-status").textContent, "updates.commitSummary");
});
