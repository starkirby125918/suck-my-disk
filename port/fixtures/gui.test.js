// node --test fixtures/gui.test.js
// Dependency-free tests of the actual scripts. The DOM and native bridge are test doubles.
// These checks do not replace target-OS WebView and native dialog tests.
"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const test = require("node:test");
const Disk = require("../gui/logic.js");
const source = name => fs.readFileSync(path.join(__dirname, "../gui", name), "utf8");
const html = source("index.html");
const scripts = [...html.matchAll(/<script defer src="([^"]+)"/g)].map(m => source(m[1]));
const flush = () => new Promise(resolve => setImmediate(resolve));
const sample = () => ({
  epoch: 4, root: "/tmp/演示",
  summary: {
    files: "2", directories: "0", unique_files: "1", logical_bytes: "9007199254740993",
    allocated_bytes: "18446744073709551615", skipped: "0", errors: "0",
  },
  report: {
    createdAt: new Date().toISOString(), volumeFree: "999", volumeTotal: "4096",
    things: [{
      kind: "largeFile", title: "video", bytes: "4096",
      items: [{
        id: "safe", label: "demo", bytes: "4096", tier: "2", action: { trash: { path: "/tmp/演示" } },
        preselected: false, reason: "move to trash", warnings: [], covers: [],
      }],
    }],
  },
});

test("bridge preserves exact values and refuses already-rounded data", () => {
  const report = sample();
  const data = Disk.decode(report);
  assert.equal(BigInt(data.summary.logical_bytes), 9007199254740993n);
  assert.equal(BigInt(data.summary.allocated_bytes), 18446744073709551615n);
  for (const invalid of [0, 9007199254740992, "", "1e8", null, "-4", " 4", "0xA"]) {
    report.summary.logical_bytes = invalid;
    assert.throws(() => Disk.decode(report));
  }
});

test("size formatting carries to the next SI unit and keeps signed history deltas", () => {
  for (const [bytes, label] of [[0, "0 B"], [999, "999 B"], [1000, "1 KB"], [999999, "1 MB"],
    [-1680000, "−1.7 MB"], [18446744073709551615n, "18.4 EB"]]) {
    assert.equal(Disk.size(bytes), label);
  }
});

test("guides, personal files and erasure cannot be preselected even if marked", () => {
  const items = new Map([0, 1, 2, 3, 4].map(tier => [tier, {
    id: tier, tier: String(tier), preselected: true, action: { delete: {} },
  }]));
  assert.deepEqual([...Disk.initialSelection(items)], [0, 1]);
  assert.equal(Disk.selectable({ tier: "1", action: { none: {} } }), false);
  assert.equal(Disk.trashOnly({ compound: { actions: [{ trash: {} }, { command: {} }] } }), false);
  assert.equal(Disk.trashOnly({ compound: { actions: [{ deleteAll: {} }, { delete: {} }] } }), true);
  assert.equal(Disk.trashOnly({ compound: { actions: [{ trash: {} }, { trash: {} }] } }), true);
});

test("duplicate IDs fail closed and switching between covered actions is symmetric", () => {
  const report = sample();
  const group = report.report.things[0];
  const item = group.items[0];
  group.items.push({ ...item });
  assert.throws(() => Disk.decode(report), /Duplicate/);
  group.items[1] = { ...item, id: "both", covers: ["safe"] };
  const data = Disk.decode(report), chosen = new Set();
  for (const row of [item, group.items[1], item]) {
    Disk.select(data.items, chosen, row, true);
    assert.deepEqual([...chosen], [row.id]);
  }
});

test("timeline uses adjacent samples across gaps and reports new, gone and changed groups", () => {
  const history = [
    { day: "2026-12-01", things: [{ id: "a", bytes: "6" }, { id: "b", bytes: "4" }] },
    { day: "2026-12-09", things: [{ id: "a", bytes: "5" }, { id: "c", bytes: "8" }] },
  ];
  assert.deepEqual(Disk.changes(history, 1).map(t => [t.id, t.bytes, t.delta]),
    [["c", "8", 8n], ["b", null, -4n], ["a", "5", -1n]]);
});

// Same IDs, dates, sizes and assertions as DiskCoreTests/HistoryTests.swift.
function swiftHistory() {
  return [
    ["2026-11-01", [["project:a", 10], ["cache:b", 5], ["model:old", 2]]],
    ["2026-11-03", [["project:a", 13], ["cache:b", 5], ["cache:gone", 4]]],
    ["2026-11-05", [["project:a", 12], ["cache:b", 5], ["model:new", 1]]],
    ["2026-11-06", [["project:later", 9]]],
  ].map(([day, rows]) => ({ day, things: rows.map(([id, gb]) => ({
    id, title: id, kind: id.startsWith("cache:") ? "devCache" : id.split(":")[0], bytes: String(gb * 1e9),
  })) }));
}

test("dayIsComparedWithTheLastDayBeforeItWithARecord", () => {
  const history = swiftHistory();
  assert.equal(Disk.previousDay(history, 2).day, "2026-11-03");
  const detail = Disk.changes(history, 2);
  assert.deepEqual(detail.map(t => t.id), ["cache:gone", "project:a", "model:new", "cache:b"]);
  const [gone, project, added, unchanged] = detail;
  assert.equal(project.delta, -1000000000n);
  assert.equal(unchanged.delta, 0n);
  assert.equal(added.previous, undefined);
  assert.equal(added.bytes, "1000000000");
  assert.equal(gone.bytes, null);
  assert.equal(gone.previous, "4000000000");
  assert.equal(gone.kind, "devCache");
});

test("aDayWithoutRecordsIsPassedOver", () => {
  const history = swiftHistory();
  history.splice(1, 0, { day: "2026-11-02", things: [] });
  assert.equal(Disk.previousDay(history, 2).day, "2026-11-01");
  const rows = new Map(Disk.changes(history, 2).map(r => [r.id, r]));
  assert.equal(rows.get("project:a").delta, 3000000000n);
  assert.equal(rows.get("model:old").bytes, null);
  assert.equal(rows.get("cache:gone").previous, undefined);
});

test("theFirstDayHasNothingToCompareWith", () => {
  const history = swiftHistory();
  assert.equal(Disk.previousDay(history, 0), undefined);
  const detail = Disk.changes(history, 0);
  assert.deepEqual(detail.map(t => t.id), ["project:a", "cache:b", "model:old"]);
  assert.ok(detail.every(t => t.previous === undefined));
});

test("history respects current titles and kinds and breaks exact ties by title then ID", () => {
  const history = [
    { things: [{ id: "a", title: "Former", kind: "app", bytes: "18446744073709551611" }] },
    { things: [
      { id: "z", title: "B", bytes: "3" },
      { id: "d", title: "A", bytes: "3" },
      { id: "c", title: "A", bytes: "3" },
      { id: "a", title: "Renamed", kind: "project", bytes: "18446744073709551614" },
    ] },
  ];
  const rows = Disk.changes(history, 1);
  assert.deepEqual(rows.map(r => r.id), ["a", "c", "d", "z"]);
  assert.equal(rows[0].delta, 3n);
  assert.equal(rows[0].kind, "project");
  assert.equal(rows[0].title, "Renamed");
});

test("treemap rectangles tile the bounds with no overlap and ignore empty files", () => {
  assert.deepEqual(Disk.treemap([{ bytes: "0" }], 32, 12), []);
  const rows = Array.from({ length: 100 }, (_, i) => ({ bytes: String(i * i) }));
  const rects = Disk.treemap(rows, 1000, 420);
  assert.equal(rects.length, 99);
  const area = rects.reduce((n, r) => n + r.w * r.h, 0);
  assert.ok(Math.abs(area - 420000) < 0.001);
  for (const [i, r] of rects.entries()) {
    assert.ok(r.w > 0 && r.h > 0 && r.x >= 0 && r.x + r.w <= 1000.001 && r.y + r.h <= 420.001);
    for (const s of rects.slice(i + 1)) {
      const overlap = (x, y, a, b) => Math.min(x + a, y + b) - Math.max(x, y) > 0.001;
      assert.ok(!overlap(r.x, s.x, r.w, s.w) || !overlap(r.y, s.y, r.h, s.h));
    }
  }
});

class Element {
  constructor(tag) {
    this.tag = tag;
    this.value = "";
    this.children = [];
    this.dataset = {};
    this.style = {};
    this.classList = { toggle: (key, set) => { this[key] = set; } };
  }
  append(...children) { this.children.push(...children); }
  prepend(...children) { this.children.unshift(...children); }
  replaceChildren(...children) { this.children = children; }
  setAttribute(k, v) { this[k] = v; }
  after(element) { this.following = element; }
  set textContent(value) { this.children = [value]; }
  get textContent() { return this.children.map(c => c instanceof Element ? c.textContent : c).join(""); }
  get firstChild() { return this.children[0]; }
  find(tag) { return [this, ...this.children.filter(c => c instanceof Element).flatMap(c => c.find())].filter(c => !tag || c.tag === tag); }
  showModal() { assert.ok(!this.open); this.open = true; }
  close() { this.open = false; }
  scrollIntoView() {}
  click() { if (!this.disabled) return this.onclick(); }
}

async function app(responder, language = "en-US") {
  const nodes = Object.fromEntries([...html.matchAll(/<(\w+) id="([^"]+)"/g)].map(m => [m[2], new Element(m[1])]));
  const calls = [];
  const document = {
    documentElement: new Element("html"),
    getElementById: id => nodes[id] ?? nodes.modal.find().find(n => n.id === id),
    createElement: tag => new Element(tag),
    createElementNS: (_, tag) => new Element(tag),
    querySelector: () => null,
    querySelectorAll: selector => selector === "[data-preview]"
      ? nodes.content.find("button").filter(c => c.dataset.preview)
      : nodes.content.find("input").filter(c => c.dataset.candidate),
    addEventListener(k, v) { this[k] = v; },
  };
  const core = {
    Channel: class {},
    invoke(command, args) {
      calls.push({ command, args });
      return responder(command, args);
    },
  };
  const window = { __TAURI__: { core }, matchMedia: () => ({ matches: false, addEventListener() {} }) };
  let tick;
  const ctx = vm.createContext({
    document, window, navigator: { language }, AbortController, localStorage: {},
    requestAnimationFrame: fn => fn(), setInterval: fn => { tick = fn; }, setTimeout: fn => setImmediate(fn),
  });
  for (const script of scripts) vm.runInContext(script, ctx);
  await flush();
  const run = command => vm.runInContext(command, ctx);
  return {
    ...nodes, calls, run, state: run("ui"), document, tick,
    click(node, label) {
      const button = node.find("button").find(b => b.textContent === label);
      assert.ok(button, "button missing " + label);
      return button.click();
    },
  };
}

test("empty launch, picker cancellation and language switches do not silently scan a home directory", async () => {
  const x = await app(() => null);
  assert.match(x.content.textContent, /Choose folder/);
  await x.click(x.content, "Choose folder");
  await x.run("toggleLanguage()");
  assert.match(x.content.textContent, /选择文件夹/);
  x.document.keydown({ key: "F5", preventDefault() {} });
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "choose_folder"]);
  assert.ok(x.calls.every(c => Object.keys(c.args).sort().join() === "days,zh"));
});

test("native scan errors discard stale results and a later retry can succeed", async () => {
  let fail = false;
  const x = await app(() => {
    if (fail) throw new Error("<b>cannot open</b>");
    return sample();
  });
  assert.match(x.content.textContent, /9,007,199,254,740,993/);
  fail = true;
  await x.run("scan('scan')");
  assert.equal(x.state.data, null);
  assert.match(x.alert.textContent, /<b>cannot open/);
  assert.doesNotMatch(x.content.textContent, /9,007/);
  fail = false;
  await x.click(x.content, "Rescan");
  assert.equal(x.state.data.root, "/tmp/演示");
});

test("delayed scan blocks reentry and cancellation uses its own command", async () => {
  let release;
  const x = await app(command => command === "scan" ? new Promise(resolve => { release = resolve; }) : null);
  assert.equal(x.state.busy, true);
  await x.run("scan('scan')");
  await x.click(x.modal, "Stop");
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "cancel"]);
  release(null);
  await flush();
  assert.equal(x.state.busy, false);
});

test("offline demo opens every category, switches language and theme, drills down and simulates cleanup without native calls", async () => {
  const x = await app(() => ({ demo: true }), "zh-CN");
  assert.equal(x.state.picked.size, 2);
  for (const id of Disk.kinds) {
    await x.run("navigate('" + id + "')");
    assert.ok(x.content.find("input").length);
  }
  await x.run("navigate('map')");
  assert.ok(x.content.find("button").length > 5);
  await x.run("openPage([...ui.stack, ui.listing.rows[0]], 0)");
  assert.equal(x.state.stack.length, 2);
  await x.run("navigate('history')");
  assert.equal(x.state.rows.length, 10);
  await x.run("navigate('settings')");
  x.run("toggleTheme()");
  assert.equal(x.document.documentElement.dark, true);
  await x.run("toggleLanguage()");
  await x.run("preview()");
  assert.match(x.modal.textContent, /Demo/);
  await x.click(x.modal, "Simulate");
  await x.click(x.modal, "Done and refresh");
  await x.run("navigate('journal')");
  assert.equal(x.state.rows.length, 2);
  assert.match(x.content.textContent, /Simulated move/);
  assert.deepEqual(x.calls.map(c => c.command), ["scan"]);
});

test("native preview receives selected IDs only and execution only receives epoch, opaque plan and progress channel", async () => {
  const data = sample();
  const x = await app((command, args) => {
    if (command === "scan") return data;
    if (command === "preview") return { items: data.report.things[0].items, warnings: [], freed: "0", planId: "opaque" };
    if (command === "confirm") {
      assert.equal(args.planId, "opaque");
      assert.equal(args.epoch, data.epoch);
      assert.deepEqual(Object.keys(args).sort(), ["epoch", "planId", "progress"]);
    }
    return null;
  });
  await x.run("navigate('largeFile')");
  const box = x.content.find("input").find(i => i.type === "checkbox");
  box.checked = true;
  box.onchange();
  await x.run("preview()");
  assert.equal(JSON.stringify(x.calls.at(-1).args), '{"epoch":4,"ids":["safe"]}');
  await x.click(x.modal, "Cancel");
  assert.equal(x.calls.at(-1).command, "discard_preview");
  await x.run("preview()");
  await x.click(x.modal, "Confirm cleanup");
  assert.equal(x.calls.at(-1).command, "confirm");
  assert.equal(x.state.data.root, data.root);
});

test("demo volume selection, navigation and cancellation never access the machine", async () => {
  const x = await app(() => ({ demo: true }));
  await x.run("navigate('disks')");
  await x.content.find("button").at(-1).click();
  assert.equal(x.state.data.root, "/Studio SSD");
  assert.equal(x.state.data.external, true);
  assert.doesNotMatch(x.nav.textContent, /Browsers/);
  await x.run("preview()");
  const run = x.click(x.modal, "Simulate");
  await x.click(x.modal, "Stop");
  await run;
  await x.click(x.modal, "Done and refresh");
  assert.equal(x.state.picked.size, 1);
  assert.equal(x.state.demo.journal.length, 0);
  await x.run("navigate('disks')");
  await x.content.find("button")[1].click();
  assert.equal(x.state.data.root, "/Studio");
  assert.equal(x.state.picked.size, 2);
  assert.deepEqual(x.calls.map(c => c.command), ["scan"]);
});

test("periodic refresh pauses while manually selected or previewing", async () => {
  const x = await app(() => sample());
  Object.assign(x.state, { auto: true, manual: true, lastScan: 0, lastFullScan: 0 });
  x.tick();
  x.state.manual = false;
  x.modal.showModal();
  x.tick();
  assert.equal(x.calls.length, 1);
  x.modal.close();
  x.tick();
  await flush();
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "scan", "monitor"]);
});

test("watch invalidation blocks an open preview and retains manual picks until rescan", async () => {
  let changed = false;
  const data = sample();
  const x = await app(command => {
    if (command === "monitor") return { active: true, changed, limited: false };
    if (command === "preview") return { items: data.report.things[0].items, warnings: [], freed: "0", planId: "approval" };
    return data;
  });
  await x.run("setAuto(true)");
  await x.run("navigate('largeFile')");
  const box = x.content.find("input").find(i => i.type === "checkbox");
  box.checked = true;
  box.onchange();
  await x.run("preview()");
  changed = true;
  await x.tick();
  assert.ok(x.state.stale);
  assert.ok(!x.stale.hidden);
  assert.ok(x.document.getElementById("confirm-action").disabled);
  await x.click(x.modal, "Confirm cleanup");
  assert.equal(x.calls.filter(c => c.command === "confirm").length, 0);
  await x.click(x.modal, "Cancel");
  changed = false;
  await x.click(x.stale, "Rescan");
  assert.equal(x.state.stale, false);
  assert.equal(x.state.picked.size, 1);
});

test("only watcher-driven updates can use event patches, even during continuous change", async () => {
  const x = await app(command => {
    if (command === "monitor") return { active: true, changed: true, limited: false };
    if (command === "refresh_events") return { ...sample(), watch: { active: true, changed: false } };
    return sample();
  });
  Object.assign(x.state, { auto: true, lastScan: Date.now() - 8000, monitoring: { active: true } });
  await x.tick();
  await flush();
  assert.equal(x.calls.at(-1).command, "refresh_events");
  assert.deepEqual(Object.keys(x.calls.at(-1).args).sort(), ["days", "epoch", "zh"]);
  x.state.lastFullScan = 0;
  await x.tick();
  await flush();
  assert.deepEqual(x.calls.slice(-2).map(c => c.command), ["scan", "monitor"]);
  x.document.keydown({ key: "F5", preventDefault() {} });
  await flush();
  assert.deepEqual(x.calls.slice(-2).map(c => c.command), ["scan", "monitor"]);
});

test("volume and disk-map requests never accept a client pathname", async () => {
  const x = await app(command => {
    if (command === "volumes") return { epoch: 8, disks: [{ path: "/media/测试", free: null }] };
    if (command === "listing") return { rows: [], count: 0 };
    return sample();
  });
  await x.run("navigate('disks')");
  await x.content.find("button").at(-1).click();
  assert.equal(x.calls.at(-1).command, "inspect_volume");
  assert.deepEqual(Object.keys(x.calls.at(-1).args).sort(), ["days", "disk", "epoch", "zh"]);
  await x.run("navigate('map')");
  assert.equal(JSON.stringify(x.calls.at(-1).args), '{"epoch":4,"node":0,"offset":0}');
});

test("CSP permits only local assets and commands are scoped to the main window", () => {
  const cfg = JSON.parse(source("../crates/smd-gui/tauri.conf.json"));
  const { csp, capabilities } = cfg.app.security;
  assert.match(csp, /default-src 'self'/);
  assert.doesNotMatch(csp, /unsafe-inline|unsafe-eval|https:/);
  assert.equal(capabilities.length, 1);
  assert.deepEqual(capabilities[0].windows, ["main"]);
  assert.ok(capabilities[0].permissions.every(p => /^allow-[a-z-]+$/.test(p)));
  for (const script of scripts) assert.doesNotMatch(script, /innerHTML|fetch\(|\.eval\(/);
});

test("offline update UI disables verification without a trusted build key", async () => {
  const x = await app(command => command === "scan" ? null : { version: "fixture", trusted: false });
  await x.run("navigate('settings')");
  assert.match(x.content.textContent, /no trusted release key/);
  await x.run("verifyUpdate()");
  assert.equal(x.calls.length, 2);
  assert.equal(JSON.stringify(x.calls[1].args), '{"verify":false}');
});

test("offline verification neither supplies a file path nor invokes staging or installation", async () => {
  const x = await app((command, args) => {
    if (command === "scan") return null;
    return args.verify ? { archive: "sample.zip", bytes: "456", version: "2", sha256: "digest" }
      : { version: "1", trusted: true };
  });
  await x.run("navigate('settings')");
  await x.click(x.content, "Choose release folder and verify");
  assert.equal(JSON.stringify(x.calls.at(-1).args), '{"verify":true}');
  assert.match(x.modal.textContent, /sample.zip/);
  assert.match(x.modal.textContent, /digest/);
  await x.click(x.modal, "Done");
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "check_update", "check_update"]);
});
