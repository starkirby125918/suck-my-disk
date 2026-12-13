"use strict";

// Synthetic data only. There is no Tauri import or native command in this module.
function createDemo(zh, previous) {
  const state = previous?.state ?? { index: 0, disks: [{}, {}] };
  const volumes = state.disks.map((memory, index) => sampleDisk(zh, index === 1, memory));
  let disk = volumes[state.index];
  return {
    state,
    get history() { return disk.history; },
    get journal() { return disk.journal; },
    get disks() { return { epoch: 1, disks: volumes.map(({ path, free }) => ({ path, free })) }; },
    scan(index) {
      if (index !== undefined) disk = volumes[state.index = index];
      return disk.scan();
    },
    listing: node => disk.listing(node),
    run: (...args) => disk.run(...args),
    restore: recovery => disk.restore(recovery),
  };
}

function sampleDisk(zh, external, memory) {
  const L = (cn, en) => zh ? cn : en;
  const root = external ? "/Studio SSD" : "/Studio";
  const gb = n => String(Math.round(n * 1e9));
  const free = gb(external ? 612 : 61.4);
  const specs = external ? [
    ["project", "tile-engine", "Projects/tile-engine/target", 12.6, true, L("Rust 编译产物", "Rust build output")],
    ["media", L("渲染帧", "Render frames"), "Films/harbor-documentary/render/frames", 48.6, null,
      L("请核对最终成片和素材", "Check the finished film and source footage.")],
  ] : [
    ["project", "pixel-forge", "Projects/pixel-forge/target", 18.4, true, L("编译产物，可用 cargo build 重新生成", "Build output. Restore with cargo build.")],
    ["project", "voice-clone-lab", "Projects/voice-clone-lab/.venv", 7.2, true, L("可根据锁文件重新安装", "Reinstall from the lockfile.")],
    ["project", "agent-playground", "Projects/agent-playground/node_modules", 1.6, false, L("近期修改的项目", "Recently modified project.")],
    ["devCache", "Cargo", "Tooling/cargo/registry", 9.8, false, L("再次编译时会重新下载", "Downloads again on the next build.")],
    ["devCache", "Puppeteer", "Tooling/puppeteer", 3.3, false, L("本地浏览器缓存", "Local browser cache.")],
    ["largeFile", L("视频", "Videos"), "Footage/drone-reel.mov", 23.6, false, L("原始素材，确认已有备份", "Original footage. Check your backup first.")],
    ["media", L("渲染帧", "Render frames"), "Films/harbor/frames", 35.1, null, L("请先核对原始工程和成片", "Check your source project and final cut first.")],
    ["model", "Hugging Face", "Models/whisper", 10.9, null, L("使用模型管理器核对版本", "Check versions in your model manager.")],
    ["app", "Blender", "Applications/Blender", 1.9, null, L("请在系统设置中管理应用", "Manage apps in system settings.")],
    ["appData", "Slack", "Data/Slack", 4.3, null, L("请在应用内管理数据", "Manage data inside the app.")],
    ["browser", "Firefox", "Data/Firefox", 1.4, null, L("浏览器设置 → 隐私与安全", "Browser settings → Privacy & Security")],
  ];
  const entries = specs.map(([kind, title, suffix, amount, pre, reason]) => {
    const path = root + "/" + suffix;
    const item = {
      id: "demo:" + suffix, label: path.split("/").pop(), path, bytes: gb(amount),
      tier: pre === null ? "3" : pre ? "1" : "2", action: pre === null ? { none: {} } : { trash: { path } },
      reason, estimate: "0", preselected: Boolean(pre), warnings: [], covers: [],
    };
    return { id: suffix, title, kind, path, bytes: item.bytes, items: [item] };
  });
  const history = [];
  const journal = memory.journal ??= [];
  const removed = memory.removed ??= new Set();
  let folders;
  function scan() {
    const things = entries.filter(t => !removed.has(t.items[0].id));
    const allocated = Disk.sum(things, "bytes").toString();
    folders = new Map([[0, []]]);
    let counter = 0;
    for (const thing of things) {
      const parts = thing.id.split("/");
      let node = 0;
      let path = root;
      for (const [i, name] of parts.entries()) {
        path += "/" + name;
        const siblings = folders.get(node);
        let row = siblings.find(r => r.name === name);
        if (!row) {
          row = { node: ++counter, name, path, bytes: "0", isDir: i < parts.length - 1 };
          siblings.push(row);
          if (row.isDir) folders.set(row.node, []);
        }
        row.bytes = row.logical = String(BigInt(row.bytes) + BigInt(thing.bytes));
        node = row.node;
      }
    }
    const summary = {
      files: String(things.length), unique_files: String(things.length),
      directories: String(folders.size - 1), logical_bytes: allocated,
      allocated_bytes: allocated, skipped: "0", errors: "0",
    };
    const report = {
      createdAt: new Date().toISOString(), volumeFree: free, volumeTotal: gb(external ? 2000 : 500),
      scanned: allocated, things,
    };
    const today = history.at(-1);
    today.things = things.map(({ id, kind, title, bytes }) => ({ id, kind, title, bytes }));
    today.categories = categoriesOf(today.things);
    today.scanned = allocated;
    return { root, epoch: 1, summary, report, external };
  }

  function categoriesOf(things) {
    return Object.fromEntries(things.map(t => [t.kind, String(Disk.sum(things.filter(x => x.kind === t.kind), "bytes"))]));
  }

  for (let age = 9; age >= 0; age--) {
    const day = new Date(Date.now() - age * 86400000).toISOString().slice(0, 10);
    const things = entries.map(({ id, kind, title, bytes }, i) => ({
      id, kind, title, bytes: String(Math.round(Number(bytes) * (1 - ((i + 1) % 4) * age / 40))),
    }));
    history.push({ day, things, categories: categoriesOf(things), scanned: Disk.sum(things, "bytes").toString(),
      free: String(BigInt(free) + BigInt(gb(age * 4))) });
  }

  function listing(node) {
    const rows = folders.get(node).sort((a, b) => Number(b.bytes) - Number(a.bytes));
    return { rows, count: rows.length };
  }

  async function run(plan, progress, signal) {
    const outcomes = [];
    for (const item of plan.items) {
      await new Promise(resolve => setTimeout(resolve, 580));
      if (signal.aborted) break;
      const row = {
        itemId: item.id, ts: new Date().toISOString(), status: "done", path: item.path,
        label: item.label, action: "trash", freeBefore: free, freeAfter: free,
        message: L("仅模拟移入回收站", "Simulated move to Trash."),
        recoveries: [{ id: String(journal.length), path: item.path, restored: false }],
      };
      removed.add(item.id);
      journal.unshift(row);
      outcomes.push(row);
      progress(row);
    }
    return outcomes;
  }

  function restore(recovery) {
    const source = journal.find(row => row.recoveries?.includes(recovery));
    if (!source || recovery.restored || !removed.delete(source.itemId)) throw new Error(L("此项已不可还原", "This item is unavailable."));
    recovery.restored = true;
    const row = {
      itemId: source.itemId, ts: new Date().toISOString(), status: "restored", path: source.path,
      label: source.label, action: "restore", freeBefore: free, freeAfter: free,
      message: L("模拟还原完成", "Simulated restore complete."),
    };
    journal.unshift(row);
    return row;
  }

  return { scan, history, journal, listing, run, restore, free, path: root };
}
