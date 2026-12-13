"use strict";

// All sizes on the Tauri bridge are decimal strings. Convert only bounded ratios to Number.
const Disk = (() => {
  const kinds = ["project", "media", "devCache", "model", "largeFile", "app", "appData", "browser", "system"];
  const units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
  const sum = (rows, key) => rows.reduce((n, row) => n + BigInt(row[key]), 0n);
  const ratio = (part, total) => BigInt(total) > 0n ? Number(BigInt(part) * 1000000n / BigInt(total)) / 1000000 : 0;
  function size(value) {
    let n = BigInt(value), unit = 0;
    const sign = n < 0n ? "−" : "";
    if (n < 0n) n = -n;
    let scale = 1n;
    while (unit < units.length - 1 && n >= 1000n * scale) {
      scale *= 1000n;
      unit++;
    }
    let rounded = (n * 10n + scale / 2n) / scale;
    if (rounded >= 10000n && unit < units.length - 1) {
      rounded = 10n;
      unit++;
    }
    const fraction = rounded % 10n ? "." + rounded % 10n : "";
    return sign + rounded / 10n + fraction + " " + units[unit];
  }

  function decode(scan) {
    if (!scan.root || !Array.isArray(scan.report.things) || !Number.isSafeInteger(scan.epoch)) throw new Error("Invalid scan");
    for (const key of ["files", "unique_files", "directories", "skipped", "errors", "logical_bytes", "allocated_bytes"]) {
      const v = scan.summary[key];
      if (typeof v !== "string" || !/^\d+$/.test(v)) throw new Error("Invalid summary");
    }
    const groups = new Map(kinds.map(key => [key, []]));
    const items = new Map();
    const paths = new Map();
    for (const thing of scan.report.things) {
      groups.get(thing.kind)?.push(thing);
      for (const item of thing.items) {
        if (items.has(item.id)) throw new Error("Duplicate candidate ID");
        items.set(item.id, item);
        if (selectable(item)) {
          const targets = new Set([item.path, ...actionPaths(item.action)]);
          for (const path of targets) {
            if (!path) continue;
            if (!paths.has(path)) paths.set(path, []);
            paths.get(path).push(item);
          }
        }
      }
    }
    return { ...scan, items, groups, paths };
  }

  function actionType(action) {
    return Object.keys(action ?? {})[0] ?? "none";
  }
  // As in Report.items(at:), match an existing candidate or one of the
  // exact paths it removes. A directory never makes its children selectable.
  function actionPaths(action) {
    if (action.compound) return action.compound.actions.flatMap(actionPaths);
    if (action.deleteAll) return action.deleteAll.paths;
    return [action.trash?.path ?? action.delete?.path];
  }
  function selectable(item) {
    return Number(item.tier) !== 3 && actionType(item.action) !== "none";
  }
  function trashOnly(action) {
    // On these platforms the executor routes Swift delete/deleteAll to Recycle too.
    return ["trash", "delete", "deleteAll"].includes(actionType(action)) ||
      (actionType(action) === "compound" && action.compound.actions.length > 0 && action.compound.actions.every(trashOnly));
  }
  function initialSelection(items) {
    return new Set([...items.values()].filter(i => selectable(i) && Number(i.tier) < 2 && i.preselected).map(i => i.id));
  }

  // Each available action may replace several others. Final conflict resolution and estimates
  // belong to the Rust planner. This only prevents contradictory choices on screen.
  function select(items, ids, item, checked) {
    if (!selectable(item) || !items.has(item.id)) return;
    if (checked) {
      for (const id of ids) {
        if (item.covers.includes(id) || items.get(id)?.covers.includes(item.id)) ids.delete(id);
      }
      ids.add(item.id);
    } else ids.delete(item.id);
  }

  // Like ReportStore.detail, compare only two samples. A volume-only day
  // with no things cannot supply a baseline for an item-by-item comparison.
  function previousDay(history, index) {
    for (let i = index - 1; i >= 0; i--) {
      if (history[i].things.length) return history[i];
    }
  }

  function changes(history, index) {
    const now = history[index].things;
    const before = new Map((previousDay(history, index)?.things ?? []).map(t => [t.id, t]));
    const rows = now.map(t => {
      const prev = before.get(t.id);
      before.delete(t.id);
      return { ...t, previous: prev?.bytes, delta: BigInt(t.bytes) - BigInt(prev?.bytes ?? 0) };
    });
    for (const old of before.values()) rows.push({ ...old, bytes: null, previous: old.bytes, delta: -BigInt(old.bytes) });
    const abs = n => n < 0n ? -n : n;
    const cmp = (a, b) => a > b ? 1 : a < b ? -1 : 0;
    return rows.sort((a, b) => cmp(abs(b.delta), abs(a.delta))
      || cmp(BigInt(b.bytes ?? 0), BigInt(a.bytes ?? 0))
      || cmp(a.title, b.title) || cmp(a.id, b.id));
  }

  // Recursively split along the longer side near half of the remaining area.
  // Ratios use the sum of displayed siblings because hard links can occur in both branches.
  function treemap(rows, width, height) {
    const rects = [];
    function split(entries, x, y, w, h) {
      if (!entries.length || w <= 0 || h <= 0) return;
      if (entries.length === 1) {
        rects.push({ row: entries[0], x, y, w, h });
        return;
      }
      const total = sum(entries, "bytes");
      let part = 0n, end = 0;
      while (part * 2n < total && end < entries.length - 1) part += BigInt(entries[end++].bytes);
      const r = ratio(part, total);
      const wide = w > h;
      const a = wide ? w * r : w, b = wide ? h : h * r;
      split(entries.slice(0, end), x, y, a, b);
      if (wide) split(entries.slice(end), x + a, y, w - a, h);
      else split(entries.slice(end), x, y + b, w, h - b);
    }
    split(rows.filter(r => BigInt(r.bytes) > 0n), 0, 0, width, height);
    return rects;
  }
  return { kinds, sum, ratio, size, decode, previousDay, changes, actionType, selectable, trashOnly, initialSelection, select, treemap };
})();

if (typeof module !== "undefined") module.exports = Disk;
