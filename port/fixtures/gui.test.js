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
      const button = node.find("button").find(b => b.textContent === label || b["aria-label"] === label);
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
  assert.ok(x.calls.every(c => Object.keys(c.args).sort().join() === "days,progress,zh"));
  assert.ok(x.calls.every(c => typeof c.args.progress.onmessage === "function"));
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
  assert.doesNotMatch(x.content.textContent, /folder access|permissions/i);
  fail = false;
  await x.click(x.content, "Rescan");
  assert.equal(x.state.data.root, "/tmp/演示");
});

test("an unsaved scan keeps the map and categories but revokes selections and snapshot commands", async () => {
  let saved = true;
  const data = projectSample();
  const target = data.report.things[1].items[0];
  target.preselected = true;
  const x = await app((command, args) => {
    if (command === "scan") return saved ? data : { ...data, epoch: 5, saveError: "Cache blocked <b>test</b>" };
    if (command === "listing") {
      assert.equal(args.epoch, 5);
      return args.node ? { count: 0, rows: [] }
        : { count: 1, rows: [{ node: 8, path: target.path, name: "target", isDir: true, bytes: target.bytes }] };
    }
    if (command === "monitor" && saved) return { active: true, changed: false };
    if (command === "check_update") return { version: "fixture", trusted: false };
    throw new Error("Unexpected " + command);
  });
  await x.run("navigate('project')");
  const old = x.content.find("input").find(b => b.type === "checkbox");
  old.onchange();
  assert.ok(x.state.manual);
  x.state.auto = true;
  saved = false;
  await x.run("scan('scan')");
  assert.equal(x.state.data.epoch, 5);
  assert.equal(x.state.picked.size, 0);
  assert.equal(x.state.manual, false);
  assert.equal(x.alert.hidden, true);
  assert.equal(x.stale.hidden, false);
  assert.match(x.stale.textContent, /could not be saved/);
  assert.match(x.stale.textContent, /Cache blocked <b>test<\/b>/);
  assert.equal(x.stale.find("b").length, 0);
  assert.match(x.content.textContent, /Read-only report/);
  assert.doesNotMatch(x.content.textContent, /selectable|Review cleanup|Periodic rescan/);
  await x.click(x.content, "Explore disk map");
  await x.run("openPage([...ui.stack, ui.listing.rows[0]], 0)");
  assert.match(x.content.textContent, /target/);
  assert.equal(x.content.find("input").length, 0);
  assert.equal(x.selection.hidden, true);
  assert.equal(x.stale.hidden, false);
  await x.run("navigate('project')");
  old.checked = true;
  old.onchange();
  assert.equal(x.state.picked.size, 0);
  assert.doesNotMatch(x.content.textContent, /Request program exit|Move to Trash/);
  assert.equal(x.content.find("input").filter(b => b.type === "checkbox").length, 0);
  x.state.picked.add(target.id);
  await x.run("preview()");
  await x.run("execute({items:[],planId:'old'})");
  await x.run("requestExit([...ui.data.items.values()][1])");
  await x.run("navigate('history')");
  await x.run("navigate('settings')");
  assert.ok(x.content.find("button").find(b => b.textContent === "On").disabled);
  await x.run("watch(true)");
  await x.run("scan('refresh_events')");
  await x.run("navigate('overview')");
  Object.assign(x.state, { lastScan: 0, lastFullScan: 0 });
  await x.tick();
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "scan", "listing", "listing", "check_update"]);
  saved = true;
  await x.click(x.stale, "Rescan");
  assert.equal(x.stale.hidden, true);
  assert.deepEqual([...x.state.picked], [target.id]);
  assert.deepEqual(x.calls.slice(-2).map(c => c.command), ["scan", "monitor"]);
  await x.run("navigate('project')");
  assert.equal(x.selection.hidden, false);
  assert.ok(x.content.find("input").some(b => b.type === "checkbox"));
});

test("watch refresh can return a read-only report and pause all periodic work until F5", async () => {
  const x = await app(command => {
    if (command === "scan") return sample();
    if (command === "monitor") return { active: true, changed: false };
    if (command === "refresh_events") return {
      ...sample(), epoch: 7, saveError: "缓存不可写", watch: { active: true, changed: true },
    };
    throw new Error("Unexpected " + command);
  }, "zh-CN");
  Object.assign(x.state, { auto: true, stale: true, lastScan: Date.now() - 7000 });
  await x.tick();
  await flush();
  assert.ok(!x.stale.hidden);
  assert.match(x.stale.textContent, /报告未能保存/);
  assert.match(x.stale.textContent, /缓存不可写/);
  assert.doesNotMatch(x.content.textContent, /预演清理|定时重扫/);
  assert.equal(x.state.data.epoch, 7);
  assert.equal(x.state.monitoring, null);
  Object.assign(x.state, { lastFullScan: 0, lastScan: 0 });
  await x.tick();
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "refresh_events"]);
  x.document.keydown({ key: "F5", preventDefault() {} });
  await flush();
  assert.deepEqual(x.calls.slice(-2).map(c => c.command), ["scan", "monitor"]);
  assert.equal(x.stale.hidden, true);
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
  assert.deepEqual(Object.keys(x.calls.at(-1).args).sort(), ["days", "disk", "epoch", "progress", "zh"]);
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

function updateInfo(online = {}, windows = false) {
  return {
    version: "0.5.0-beta.1", trusted: true, windows,
    online: {
      preferences: { channel: "stable", autoCheck: true, autoDownload: false, syncCli: false, lastCheck: 0, nextCheck: 0 },
      checked: false, ticket: 0, ready: false, onExit: false, error: null, offer: null, ...online,
    },
  };
}

test("verified update notes stay text and the bridge accepts only native action tickets", async () => {
  const offer = {
    version: "0.6.0", notes: "<b>Nothing to execute</b>", bytes: "1250000",
    method: "windows-installer", channel: "stable", syncCli: true,
  };
  const requests = [];
  const x = await app((command, args) => {
    if (command === "scan") return null;
    if (command === "check_update") return updateInfo({}, true);
    assert.equal(command, "online_update");
    assert.deepEqual(Object.keys(args).sort(), ["request", "zh"]);
    requests.push(JSON.parse(JSON.stringify(args.request)));
    if (args.request.action === "check") return updateInfo({ offer, ticket: 17 }, true);
    if (args.request.action === "download") return updateInfo({ offer, ticket: 18, ready: true }, true);
    if (args.request.action === "install") return { exit: true, pending: true, version: offer.version };
    throw new Error("Unexpected update operation");
  });
  await x.run("navigate('settings')");
  await x.click(x.content, "Check for updates");
  assert.match(x.content.textContent, /<b>Nothing to execute<\/b>/);
  assert.equal(x.content.find("b").length, 0);
  assert.match(x.content.textContent, /Includes the installed command-line tool/);
  assert.match(x.preferences.textContent, /Update/);
  assert.doesNotMatch(x.content.textContent, /Install and exit/);
  await x.click(x.content, "Download and verify");
  assert.match(x.preferences.textContent, /Ready/);
  await x.click(x.content, "Install and exit");
  assert.deepEqual(requests, [{ action: "check" }, { action: "download", ticket: 17 }, { action: "install", ticket: 18 }]);
  assert.match(x.modal.textContent, /installer has taken over/);
  assert.doesNotMatch(x.modal.textContent, /Installation complete/);
});

test("APT installations direct upgrades to the system package manager", async () => {
  const x = await app(command => {
    if (command === "scan") return null;
    return updateInfo({ offer: { version: "0.6.0", notes: "Changes", bytes: "20", method: "apt" } });
  });
  await x.run("navigate('settings')");
  assert.match(x.content.textContent, /APT manages this installation/);
  assert.match(x.content.textContent, /trusted repository/);
  assert.doesNotMatch(x.content.textContent, /Download and verify|Install and exit|Install on exit|Also update installed CLI/);
});

test("local mirrors use a native picker, pause network timers and never inherit automatic installation", async () => {
  const actions = [];
  const x = await app((command, args) => {
    if (command === "scan") return null;
    if (command === "check_update") return updateInfo();
    actions.push(JSON.parse(JSON.stringify(args.request)));
    if (args.request.action === "stageMirror") return { staged: "/private/staged", version: "1.0.0" };
    if (args.request.action === "leaveMirror") return updateInfo();
    return updateInfo({ local: true, ticket: 51, offer: { version: "1.0.0", bytes: "200", method: "windows-portable" } }, true);
  });
  await x.run("navigate('settings')");
  await x.click(x.content, "Choose signed local mirror");
  assert.match(x.content.textContent, /Online checks and installation on exit are paused/);
  assert.doesNotMatch(x.content.textContent, /Install on exit|Install and exit|Download automatically/);
  await x.click(x.content, "Check for updates");
  await x.run("updateTick()");
  await x.click(x.content, "Stage portable files");
  assert.match(x.modal.textContent, /No installation or launch/);
  await x.click(x.modal, "Done");
  await x.click(x.content, "Leave local mirror");
  assert.deepEqual(actions, [{ action: "mirror" }, { action: "stageMirror", ticket: 51 }, { action: "leaveMirror" }]);
});

test("Windows portable builds and unknown install methods cannot offer installation", async () => {
  for (const method of ["windows-portable", "unknown"]) {
    const x = await app(command => command === "scan" ? null :
      updateInfo({ offer: { version: "0.7.0", notes: "Update", method, bytes: "30" } }, true));
    await x.run("navigate('settings')");
    assert.doesNotMatch(x.content.textContent, /Install on exit|Install and exit|Download automatically|Also update installed CLI/);
    if (method === "windows-portable") {
      assert.match(x.content.textContent, /smd update --stage <new-directory>/);
    }
    assert.deepEqual(x.calls.map(c=>c.command),["scan","check_update"]);
  }
});

test("automatic update consent is restored from the native response after a declined prompt", async () => {
  const p = updateInfo().online.preferences;
  const x = await app((command, args) => {
    if (command === "scan") return null;
    if (command === "online_update") {
      const r = args.request;
      if (r.action === "setDownload") p.autoDownload = r.enabled;
      else if (r.action === "setSyncCli") p.syncCli = r.enabled;
      else if (r.action === "setChannel") p.channel = r.channel;
      else assert.equal(r.action, "setExit");
    }
    return updateInfo({ preferences: { ...p } }, true);
  });
  const checkbox = label => x.content.find("input").find(i => i["aria-label"] === label);
  const enable = label => {
    const box = checkbox(label);
    box.checked = true;
    return box.onchange();
  };
  await x.run("navigate('settings')");
  assert.equal(checkbox("Install on exit this session").disabled, true);
  await x.click(x.content, "Beta");
  assert.equal(x.state.version.online.preferences.channel, "beta");
  await enable("Download automatically");
  await enable("Also update installed CLI");
  assert.equal(checkbox("Install on exit this session").disabled, false);
  await enable("Install on exit this session");
  assert.equal(checkbox("Install on exit this session").checked, false);
  assert.deepEqual(JSON.parse(JSON.stringify(x.calls.slice(2).map(c => c.args.request))), [
    { action: "setChannel", channel: "beta" }, { action: "setDownload", enabled: true },
    { action: "setSyncCli", enabled: true }, { action: "setExit", enabled: true },
  ]);
});

test("automatic checks respect scans, modals, demos, read-only reports and untrusted builds", async () => {
  for (const scan of [{ demo: true }, { ...sample(), saveError: "failed" }, null]) {
    const x = await app(command => {
      if (command === "scan") return scan;
      if (command === "check_update") return { version: "1", trusted: false };
      throw new Error("Unexpected operation");
    });
    if (!scan) await x.run("navigate('settings')");
    await x.run("updateTick()");
    await x.run("updateRequest({action:'check'})");
    assert.equal(x.calls.some(c => c.command === "online_update"), false);
  }
  const x = await app(command => command === "scan" ? null : updateInfo({ checked: true }));
  x.state.busy = true;
  await x.run("updateTick()");
  x.state.busy = false;
  x.modal.showModal();
  await x.run("updateTick()");
  x.modal.close();
  assert.equal(x.calls.length, 1);
  await x.run("updateTick()");
  assert.equal(JSON.stringify(x.calls.at(-1).args), '{"request":{"action":"tick"},"zh":false}');
  assert.equal(x.state.version.online.checked, true);
});

test("a delayed background result never replaces a manual check or error", async () => {
  let finish;
  const x = await app((command, args) => {
    if (command === "scan") return null;
    if (command === "check_update") return updateInfo();
    if (args.request.action === "tick") return new Promise(resolve => { finish = resolve; });
    return updateInfo({ error: "broken signature" });
  }, "zh-CN");
  await x.run("navigate('settings')");
  const pending = x.run("updateTick()");
  await x.run("updateTick()");
  await x.click(x.content, "检查更新");
  finish(updateInfo({ checked: true }));
  await pending;
  assert.match(x.content.textContent, /broken signature/);
  assert.doesNotMatch(x.content.textContent, /已是此通道的最新版本/);
  assert.equal(x.calls.filter(c => c.args.request?.action === "tick").length, 1);
});

test("home and recent selection send only native commands and scoped indexes", async () => {
  const welcome = { welcome: true, epoch: 8, available: true, roots: ["/demo/app", "/tmp/演示"] };
  const x = await app((command, args) => {
    if (command === "scan" || command === "new_scan") return welcome;
    if (command === "scan_recent") {
      assert.deepEqual(Object.keys(args).sort(), ["days", "epoch", "index", "progress", "zh"]);
      assert.equal(args.epoch, 8);
      assert.equal(args.index, 1);
      return sample();
    }
    if (command === "scan_home") return sample();
    throw new Error(command);
  });
  assert.match(x.content.textContent, /Recently scanned/);
  assert.equal(x.state.data, null);
  assert.deepEqual(x.calls.map(c => c.command), ["scan"]);
  await x.click(x.content, "/tmp/演示");
  assert.ok(x.state.data);
  await x.click(x.toolbar, "New scan");
  assert.equal(x.state.data, null);
  await x.click(x.content, "Scan home folder");
  assert.ok(x.state.data);
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "scan_recent", "new_scan", "scan_home"]);
  assert.deepEqual(Object.keys(x.calls.at(-1).args).sort(), ["days", "progress", "zh"]);
});

test("recent paths are inert text and clearing shortcuts is an explicit action", async () => {
  const root = "/tmp/<b>example</b>";
  const x = await app(command => command === "scan"
    ? { welcome: true, epoch: 4, available: true, roots: [root] }
    : null, "zh-CN");
  assert.equal(x.content.find("b").length, 0);
  assert.ok(x.content.textContent.includes(root));
  await x.click(x.content, "清空列表");
  await x.click(x.modal, "取消");
  assert.ok(x.content.textContent.includes(root));
  assert.equal(x.calls.length, 1);
  await x.click(x.content, "清空列表");
  await x.click(x.modal, "清空列表");
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "clear_recent"]);
  assert.equal(x.content.textContent.includes(root), false);
  assert.equal(JSON.stringify(x.calls.at(-1).args), "{}");
});

test("live counters use exact strings without a fictional percentage", async () => {
  let complete;
  const x = await app(() => new Promise(resolve => {complete = resolve;}));
  const bridge = x.calls[0].args.progress;
  bridge.onmessage({ files: "9007199254740993", directories: "54", allocated_bytes: "345000" });
  assert.match(x.modal.textContent, /9,007,199,254,740,993/);
  assert.match(x.modal.textContent, /54/);
  assert.match(x.modal.textContent, /345 KB/);
  assert.doesNotMatch(x.modal.textContent, /%/);
  const report = sample();
  complete(report);
  await flush();
  assert.equal(x.modal.open, false);
  assert.equal(x.state.data.root, report.root);
});

function journalSample(windows = false) {
  return { epoch: 42, windows, root: "/tmp/tree", rows: [{
    status: "done", label: "Sample", path: "/tmp/tree/item", ts: new Date().toISOString(), action: "trash",
    message: "", freeBefore: "2147483648", freeAfter: "2147483648",
    recoveries: windows ? [] : [
      { id: "0", path: "/tmp/tree/item", restored: false },
      { id: "", path: "/tmp/tree/older", restored: true },
    ],
  }] };
}

test("journal can be opened with no scan, restoration stays scoped to one native receipt", async () => {
  const journal = journalSample();
  const x = await app((command, args) => {
    if (command === "scan") return { welcome: true, roots: [], available: true };
    if (command === "journal") return journal;
    if (command === "restore_entry") {
      assert.deepEqual(JSON.parse(JSON.stringify(args)), { epoch: 42, index: 0, zh: false });
      const row = journal.rows[0];
      row.recoveries[0].restored = true;
      return { ...row, action: "restore", status: "done", recoveries: [] };
    }
    throw new Error(command);
  });
  await x.click(x.content, "Open a folder’s journal");
  assert.equal(x.calls.at(-1).args.source, "choose");
  assert.equal(x.state.data, null);
  assert.equal(x.content.find("button").filter(b => b.textContent === "Restore to original location").length, 1);
  await x.click(x.content, "Restore to original location");
  await x.click(x.modal, "View journal");
  assert.equal(x.calls.at(-1).args.source, "reload");
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "journal", "restore_entry", "journal"]);
  assert.doesNotMatch(x.content.textContent, /Restore to original location/);
  assert.equal(x.state.page, "journal");
});

test("declined native restore keeps the journal while a failed restore invalidates cleanup", async () => {
  let fail = false;
  const x = await app((command, args) => {
    if (command === "scan") return sample();
    if (command === "journal") return journalSample();
    if (command === "restore_entry" && fail) throw new Error("A file is already there");
    return null;
  });
  await x.run("navigate('journal')");
  await x.click(x.content, "Restore to original location");
  assert.equal(x.state.page, "journal");
  assert.equal(x.state.stale, false);
  fail = true;
  await x.click(x.content, "Restore to original location");
  assert.match(x.alert.textContent, /already there/);
  assert.equal(x.state.stale, true);
  assert.equal(x.state.page, "journal");
  await x.run("restoreEntry({ id: '/tmp/x', restored: false })");
  await x.run("restoreEntry({ id: '9007199254740993', restored: false })");
  await x.run("restoreEntry({ id: '0', restored: true })");
  assert.equal(x.calls.filter(c => c.command === "restore_entry").length, 2);
});

test("system launches allow only the fixed Trash or installed-apps destinations", async () => {
  const x = await app(command => {
    if (command === "journal") return journalSample(true);
    if (command === "scan") return { ...sample(), windows: true };
    return null;
  });
  await x.run("navigate('app')");
  await x.click(x.content, "Open Installed apps");
  await x.run("navigate('journal')");
  assert.doesNotMatch(x.content.textContent, /Restore to original location/);
  await x.click(x.content, "Open Recycle Bin");
  await x.run("openSystem('file:///private')");
  const requests = x.calls.filter(c => c.command === "open_system");
  assert.deepEqual(requests.map(c => JSON.stringify(c.args)), ['{"page":"apps"}', '{"page":"trash"}']);
  const linux = await app(command => command === "journal" ? journalSample(false) : sample());
  await linux.run("openSystem('apps')");
  await linux.run("navigate('journal')");
  await linux.click(linux.content, "Open Trash");
  assert.deepEqual(linux.calls.map(c => c.command), ["scan", "journal", "open_system"]);
});

test("irreversible actions require explicit acknowledgement and disk changes veto the confirmation", async () => {
  const data = sample(), item = data.report.things[0].items[0];
  Object.assign(item, { tier: "4", action: { erase: { db: "/tmp/History", sql: ["private-statement"] } } });
  const x = await app(command => {
    if (command === "preview") return { items: [item], warnings: [], freed: "0", planId: "opaque" };
    return data;
  });
  x.state.picked.add(item.id);
  await x.run("preview()");
  assert.match(x.modal.textContent, /Irreversible/);
  assert.doesNotMatch(x.modal.textContent, /private-statement/);
  const confirm = x.document.getElementById("confirm-action");
  const ack = x.modal.find("input").find(c => c.type === "checkbox");
  assert.equal(confirm.disabled, true);
  ack.checked = true;
  ack.onchange();
  assert.equal(confirm.disabled, false);
  x.state.stale = true;
  x.run("showFreshness()");
  ack.onchange();
  assert.equal(confirm.disabled, true);
  await confirm.click();
  assert.equal(x.calls.some(c => c.command === "confirm"), false);
});

test("verified update requires a second choice and staging accepts only an opaque ticket", async () => {
  const x = await app((command, args) => {
    if (command === "scan") return null;
    if (command === "stage_update") return { version: "2.0", directory: "/isolated/stage" };
    return args.verify ? { archive: "release.zip", bytes: "2048", version: "2.0", sha256: "test", ticket: 9 }
      : { version: "1", trusted: true };
  });
  await x.run("navigate('settings')");
  await x.click(x.content, "Choose release folder and verify");
  assert.equal(x.calls.filter(c => c.command === "stage_update").length, 0);
  await x.click(x.modal, "Choose staging folder");
  assert.equal(JSON.stringify(x.calls.at(-1).args), '{"ticket":9,"zh":false}');
  assert.equal(x.calls.at(-1).command, "stage_update");
  assert.match(x.modal.textContent, /\/isolated\/stage/);
  assert.match(x.modal.textContent, /No installation/);
});

test("simulated recovery is isolated per disk, single-use and survives a language switch", async () => {
  const x = await app(() => ({ demo: true }));
  await x.run("preview()");
  await x.click(x.modal, "Simulate");
  await x.click(x.modal, "Done and refresh");
  const after = BigInt(x.state.data.summary.allocated_bytes);
  await x.run("navigate('journal')");
  await x.run("toggleLanguage()");
  const receipt = x.state.rows[0].recoveries[0];
  await x.click(x.content, "还原到原位置");
  await x.click(x.modal, "模拟还原");
  await x.click(x.modal, "查看日志");
  assert.ok(receipt.restored);
  assert.ok(BigInt(x.state.data.summary.allocated_bytes) > after);
  assert.equal(x.state.rows.length, 3);
  assert.throws(() => x.state.demo.restore(receipt));
  await x.run("navigate('disks')");
  await x.content.find("button").at(-1).click();
  assert.throws(() => x.state.demo.restore(receipt));
  await x.run("navigate('journal')");
  assert.equal(x.state.rows.length, 0);
  assert.deepEqual(x.calls.map(c => c.command), ["scan"]);
});

test("mapAddsOnlyListedItems", async () => {
  const data = sample();
  const item = data.report.things[0].items[0];
  Object.assign(item, {
    path: "/tmp/example", action: { compound: { actions: [
      { deleteAll: { paths: ["/tmp/example", "/tmp/cache"] } },
      { trash: { path: "/tmp/archive" } },
    ] } },
  });
  data.report.things[0].items.push({
    ...item, path: "/tmp/protected", tier: "3", id: "protected",
  });
  const decoded = Disk.decode(data);
  assert.equal(decoded.paths.get("/tmp/example").length, 1);
  for (const selected of ["/tmp/example", "/tmp/cache", "/tmp/archive"]) {
    assert.deepEqual(decoded.paths.get(selected), [item]);
  }
  for (const other of ["/tmp", "/tmp/example/child", "/tmp/example-extra", "/tmp/protected"]) {
    assert.ok(!decoded.paths.has(other));
  }
  const x = await app((command, args) => {
    if (command === "scan") return data;
    if (command === "listing") return args.node === 0
      ? { count: 1, rows: [{ node: 3, path: "/tmp/cache", name: "cache", isDir: true, bytes: "321" }] }
      : { count: 0, rows: [] };
  });
  await x.run("navigate('map')");
  await x.run("openPage([...ui.stack, ui.listing.rows[0]], 0)");
  const boxes = x.content.find("input").filter(b => b.dataset.candidate);
  assert.deepEqual(boxes.map(b => b.dataset.candidate), ["safe"]);
  boxes[0].checked = true;
  boxes[0].onchange();
  assert.deepEqual([...x.state.picked], ["safe"]);
  assert.equal(JSON.stringify(x.calls.at(-1).args), '{"epoch":4,"node":3,"offset":0}');
});

test("review reports deduplicated Trash allocation and hard links without adding them to immediate savings", async () => {
  const data = sample();
  const x = await app(command => {
    if (command === "scan") return data;
    if (command === "preview") return {
      items: data.report.things[0].items, warnings: [], freed: "0", planId: "opaque",
      recycledBytes: "9007199254740993", linkedBytes: "1099511627776",
    };
  });
  x.state.picked.add("safe");
  await x.run("navigate('largeFile')");
  assert.match(x.selection.textContent, /Item sizes 4.1 KB/);
  assert.match(x.selection.textContent, /Immediate savings 0 B/);
  await x.run("preview()");
  assert.match(x.modal.textContent, /Immediate savings0 B/);
  assert.match(x.modal.textContent, /Moving to Trash9 PB/);
  assert.ok(x.modal.find("span").some(n => n.title === "9,007,199,254,740,993 B"));
  assert.match(x.modal.textContent, /1.1 TB still has hard links elsewhere/);
  assert.equal(x.document.getElementById("confirm-action").disabled, false);
});

test("entering demo releases real paths and a cancelled picker does not replace the current result", async () => {
  const x = await app(command => command === "scan" ? sample() : null);
  const data = x.state.data;
  await x.run("scan('choose_folder')");
  assert.equal(x.state.data, data);
  x.state.log = { root: "/private/file" };
  x.state.recent = { roots: ["/private/file"] };
  x.state.listing = { rows: ["/private/file"] };
  x.state.stack = ["/private/file"];
  x.state.disks = { disks: ["/private/file"] };
  await x.run("setDemo(true)");
  assert.ok(x.state.demo);
  for (const key of ["recent", "listing", "disks", "log"]) assert.equal(x.state[key], null);
  assert.equal(x.state.stack.length, 0);
  assert.equal(x.state.data.root, "/Studio");
  assert.throws(() => x.run("invoke('scan_home')"), /Offline demo/);
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "choose_folder", "set_demo"]);
});

function projectSample() {
  const data = sample();
  const target = "/tmp/演示/target";
  data.report.things.push({ kind: "project", title: "sample", bytes: "30000000", items: [{
    id: "art:" + target, label: "target", tier: "1", path: target, bytes: "30000000",
    restore: "cargo build", action: { delete: { path: target } }, warnings: [], covers: [],
  }] });
  return data;
}

test("ordinary-permission Windows GUI can request a verified program exit", async () => {
  const x = await app(command => {
    if (command === "scan") return { ...projectSample(), windows: true };
    if (command === "request_close") return true;
    throw new Error("Unexpected command " + command);
  });
  await x.run("navigate('project')");
  assert.doesNotMatch(x.content.textContent, /administrator mode/);
  assert.match(x.content.textContent, /Request program exit/);
  const box = x.content.find("input").find(b => b.type === "checkbox");
  const action = x.content.find("button").find(b => b.textContent === "Request program exit");
  await action.click();
  assert.deepEqual(x.calls.map(c => c.command), ["scan"]);
  box.checked = true;
  box.onchange();
  await action.click();
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "request_close", "scan"]);
});

test("program exit uses only a selected report row and never retries cleanup", async () => {
  const x = await app((command, args) => {
    if (command === "scan") return projectSample();
    if (command === "request_close") {
      assert.equal(JSON.stringify(args), '{"selection":{"epoch":4,"index":1}}');
      return true;
    }
    throw new Error("Unexpected command " + command);
  });
  await x.run("navigate('project')");
  const box = x.content.find("input").find(b => b.type === "checkbox");
  const action = x.content.find("button").find(b => b.textContent === "Request program exit");
  await action.click();
  assert.equal(x.calls.length, 1);
  box.checked = true;
  box.onchange();
  await action.click();
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "request_close", "scan"]);
  assert.match(x.modal.textContent, /No cleanup was performed/);
  assert.equal(x.state.picked.size, 0);
});

test("stale, cancelled or ineligible exit requests never trigger a scan or a cleanup", async () => {
  const x = await app(command => command === "scan" ? projectSample() : false);
  await x.run("navigate('project')");
  const box = x.content.find("input").find(b => b.type === "checkbox");
  box.checked = true;
  box.onchange();
  await x.click(x.content, "Request program exit");
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "request_close"]);
  x.state.stale = true;
  await x.click(x.content, "Request program exit");
  x.state.stale = false;
  x.state.data.external = true;
  await x.click(x.content, "Request program exit");
  x.state.data.external = false;
  const row = x.state.data.items.get(box.dataset.candidate);
  row.restore = null;
  await x.click(x.content, "Request program exit");
  assert.deepEqual(x.calls.map(c => c.command), ["scan", "request_close"]);
});
