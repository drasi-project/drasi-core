// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0
// Run: node --test tests/*.test.js

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");

const sandbox = {
  window: { Handlebars: { registerHelper: () => {} } },
  document: { createElement: () => ({}), documentElement: { getAttribute: () => "dark" } },
  Map, Number, Math, Array, String, Object, RegExp, JSON, console,
};
const source = readFileSync(path.join(__dirname, "../static/js/widgets.js"), "utf8")
  .replace(/^export\s+\{[^}]*\};?\s*$/gm, "")
  .replace(/^export\s+/gm, "")
  .replace(/^import\s+.*$/gm, "");
vm.runInNewContext(source, sandbox, { filename: "widgets.js" });
const { applyResults, loadSnapshot, createWidgetRuntime, getAggregatedValue } = sandbox;
const plain = (value) => JSON.parse(JSON.stringify(value));

test("snapshot rows and repeated adds share canonical identity", () => {
  const runtime = createWidgetRuntime();
  loadSnapshot(runtime, [{ k: "pod:uid", v: { name: "before" } }]);
  assert.equal(applyResults(runtime, [{ op: "add", k: "pod:uid", data: { name: "after" } }]), true);
  assert.deepEqual(plain(runtime.rows), [{ name: "after" }]);
  applyResults(runtime, [{ op: "add", k: "other:uid", data: { name: "after" } }]);
  assert.equal(runtime.rows.length, 2, "equal values with different identities are distinct");
  loadSnapshot(runtime, []);
  assert.deepEqual(plain(runtime.rows), []);
  assert.equal(runtime.latest, null);
});

test("grouped updates preserve other groups and widget aggregation", () => {
  const runtime = createWidgetRuntime();
  loadSnapshot(runtime, [
    { k: "11", v: { floor: "one", value: 46 } },
    { k: "12", v: { floor: "two", value: 46 } },
  ]);
  applyResults(runtime, [{ op: "update", k: "11", after: { floor: "one", value: 32 } }]);
  assert.equal(runtime.rows.length, 2);
  assert.equal(getAggregatedValue(runtime, "value", "filter", "floor", "one"), 32);
  assert.equal(getAggregatedValue(runtime, "value", "filter", "floor", "two"), 46);
  assert.equal(getAggregatedValue(runtime, "value", "avg"), 39);
  assert.equal(getAggregatedValue(runtime, "value", "last"), 32);
  applyResults(runtime, [{ op: "delete", k: "11" }, { op: "delete", k: "12" }]);
  assert.equal(runtime.rows.length, 0);
  assert.equal(runtime.latest, null);
});

test("large string identities remain distinct without numeric rounding", () => {
  const runtime = createWidgetRuntime();
  applyResults(runtime, [
    { op: "add", k: "9007199254740993", data: { value: 1 } },
    { op: "add", k: "9007199254740992", data: { value: 2 } },
    { op: "update", k: "9007199254740993", after: { value: 3 } },
  ]);
  assert.deepEqual(plain(runtime.rows), [{ value: 3 }, { value: 2 }]);
});

test("patches remove fields and require resynchronization for missing rows", () => {
  const runtime = createWidgetRuntime();
  loadSnapshot(runtime, [{ k: "one", v: { name: "before", old: true, keep: 7 } }]);
  assert.equal(applyResults(runtime, [
    { op: "patch", k: "one", set: { name: "after" }, removed: ["old"] },
  ]), true);
  assert.deepEqual(plain(runtime.rows), [{ name: "after", keep: 7 }]);
  assert.equal(applyResults(runtime, [{ op: "patch", k: "missing", set: { value: 1 } }]), false);
  assert.equal(runtime.rows.length, 1, "an unknown patch must not invent a partial row");
  assert.equal(applyResults(runtime, [{ op: "patch", k: "missing", set: { value: 1 } }], true), true);
});
