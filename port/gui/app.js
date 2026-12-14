"use strict";

const preferenceKey = "smd.views.v1";
function preferences() {
  try { return JSON.parse(localStorage.getItem(preferenceKey)) ?? {}; }
  catch { return {}; }
}
const pref = preferences();
const ui = {
  zh: typeof pref.zh === "boolean" ? pref.zh : navigator.language.startsWith("zh"),
  theme: ["system", "dark", "light"].includes(pref.theme) ? pref.theme : "system",
  days: [7, 30, 60, 90].includes(pref.days) ? pref.days : 30,
  auto: pref.auto === true,
  data: null, demo: null, retry: false, busy: false, manual: false,
  picked: new Set(), page: "overview", lastScan: 0, lastFullScan: 0,
  stale: false, monitoring: null, poll: null,
  recent: null, log: null, windows: false,
};
const modal = byId("modal");
// A failed cache write leaves a displayable report, without an actionable
// snapshot. This is separate from a saved report invalidated by file events.
const readOnly = () => ui.data?.saveError != null;
const systemDark = window.matchMedia("(prefers-color-scheme: dark)");
const dark = () => ui.theme === "dark" || (ui.theme === "system" && systemDark.matches);
function applyTheme() {
  document.documentElement.classList.toggle("dark", dark());
}
function save() {
  const { zh, theme, days, auto } = ui;
  try { localStorage.setItem(preferenceKey, JSON.stringify({ zh, theme, days, auto })); }
  catch { /* A locked-down WebView may have session-only settings. */ }
}
function setAuto(value) {
  if (readOnly()) return;
  ui.auto = value;
  save();
  if (!ui.data || ui.data.external) return renderContent();
  return task(L("更新监听设置", "Updating file watches"), () => watch(value), { after: renderContent });
}
function setTheme(value) { ui.theme = value; save(); applyTheme(); renderFrame(); renderSelection(); if (ui.page === "settings") renderContent(); }
function toggleTheme() { setTheme(dark() ? "light" : "dark"); }
function toggleLanguage() {
  ui.zh = !ui.zh;
  save();
  if (ui.demo) ui.demo = createDemo(ui.zh, ui.demo);
  if (ui.page === "journal") {
    if (ui.demo) {
      ui.data = Disk.decode(ui.demo.scan());
      ui.rows = ui.demo.journal;
    }
    return render();
  }
  if (ui.data) return scan("scan");
  render();
}
function setDays(days) {
  if (days === ui.days) return;
  ui.days = days;
  save();
  if (ui.data) return scan("scan");
  renderContent();
}
systemDark.addEventListener("change", () => {
  applyTheme();
  if (!ui.busy) { renderFrame(); renderSelection(); }
});

function renderContent() {
  let view;
  switch (ui.page) {
    case "overview": view = ui.data ? overview() : welcome(); break;
    case "settings": view = settings(); break;
    case "disks": view = disks(); break;
    case "map": view = diskMap(); break;
    case "history": view = timeline(); break;
    case "journal": view = journal(); break;
    default: view = category();
  }
  byId("content").replaceChildren(view);
  showFreshness();
  renderSelection();
  if (ui.page === "history") {
    requestAnimationFrame(() => document.querySelector(".day[aria-pressed=true]")?.scrollIntoView({ block: "nearest", inline: "center" }));
  }
}

function render() {
  document.documentElement.lang = ui.zh ? "zh-CN" : "en";
  renderFrame();
  renderContent();
  byId("scroll").scrollTop = 0;
}

function showError(error) {
  const alert = byId("alert");
  alert.hidden = !error;
  if (!error) return;
  alert.replaceChildren(text(String(error), "grow"), btn(icon("close"), () => showError(null), "plain", L("关闭", "Close")));
}

function showFreshness() {
  const warning = byId("stale");
  warning.hidden = !ui.stale && !readOnly();
  if (warning.hidden) return;
  const changed = readOnly()
    ? L("扫描完成，但报告未能保存。当前为只读模式，清理和自动刷新已暂停。",
      "Scan complete. The report could not be saved. This view is read-only. Cleanup and auto-refresh are paused.")
    : L("磁盘内容已变化。重新扫描后才能预演清理。", "Files changed. Rescan before reviewing cleanup.");
  const message = div("grow", changed);
  if (readOnly() && ui.data.saveError) {
    message.append(elt("details", "save-error", elt("summary", "", L("查看原因", "Show details")), pathText(ui.data.saveError)));
  }
  warning.replaceChildren(message, btn(L("重新扫描", "Rescan"), () => scan("scan"), "link"));
  for (const b of document.querySelectorAll("[data-preview]")) b.disabled = true;
  for (const box of document.querySelectorAll("[data-candidate]")) box.showExit?.();
  const agree = byId("confirm-action");
  if (modal.open && agree && !agree.dataset.stale) {
    agree.dataset.stale = "1";
    agree.disabled = true;
    byId("modal-title").after(div("warning", changed));
  }
}

async function watch(enabled) {
  const snapshot = ui.data;
  if (!snapshot || snapshot.external || ui.demo || readOnly()) return;
  try {
    const status = await invoke("monitor", { epoch: snapshot.epoch, enabled });
    if (snapshot !== ui.data) return;
    ui.monitoring = status;
    if (status.changed && !ui.stale) {
      ui.stale = true;
      showFreshness();
    }
  } catch {
    // An OS watch limit or an unavailable backend leaves the timed scan enabled.
    ui.monitoring = { active: false };
  }
}

function invoke(command, args = {}) {
  if (ui.demo && command !== "set_demo") throw new Error("Offline demo");
  if (!window.__TAURI__?.core?.invoke) {
    throw new Error(L("请在桌面应用中打开。", "Open this page in the desktop app."));
  }
  return window.__TAURI__.core.invoke(command, args);
}

function showModal(name, contents, actions, onEscape) {
  const heading = elt("h2", "", name);
  heading.id = "modal-title";
  modal.replaceChildren(heading, contents, div("actions row", ...actions));
  modal.oncancel = e => { e.preventDefault(); onEscape?.(); };
  if (!modal.open) modal.showModal();
}

function waiting(name, contents, stoppable) {
  const stop = btn(L("停止", "Stop"), async () => {
    stop.disabled = true;
    stop.textContent = L("正在停止…", "Stopping…");
    ui.signal.abort();
    if (!ui.demo) {
      try { await invoke("cancel"); }
      catch (error) { showError(error); }
    }
  });
  showModal(name, contents, stoppable ? [stop] : [], stoppable ? () => stop.click() : null);
}

// A single flight covers native pickers, scans, paging and cleanup. The native
// session lock and epoch checks also guard against a stale or forged request.
async function task(label, work, { stop = false, content = null, after = null } = {}) {
  if (ui.busy) return;
  ui.busy = true;
  ui.signal = new AbortController();
  showError(null);
  waiting(label, content || div("spinner"), stop);
  let value, success = false;
  try {
    if (ui.poll) await ui.poll;
    value = await work();
    success = true;
  } catch (error) {
    showError(error);
  } finally {
    ui.busy = false;
    modal.close();
  }
  if (success && after) return after(value);
}

async function navigate(key) {
  if (ui.busy || modal.open || (key === "history" && readOnly())) return;
  showError(null);
  if (key === "map") return openPage([{ node: 0, name: ui.data.root }], 0);
  if (key === "journal") return openJournal(ui.log ? "reload" : "current");
  if (key === "settings" && !ui.demo) {
    ++updateGeneration;
    return task(title(key), () => invoke("check_update", { verify: false }), {
      after(info) {
        ui.version = info;
        ui.page = key;
        render();
      },
    });
  }
  if (key === "history" || key === "disks") {
    return task(title(key), () => {
      if (ui.demo) return ui.demo[key];
      if (key === "disks") return invoke("volumes");
      return invoke("records", { epoch: ui.data.epoch });
    }, { after(rows) {
      if (key === "disks") ui.disks = rows;
      else if (key === "history") {
        ui.rows = rows.slice().sort((a, b) => a.day.localeCompare(b.day));
        ui.metric = "scanned";
        ui.day = ui.rows.length - 1;
      }
      ui.page = key;
      render();
    } });
  }
  ui.page = key;
  render();
}

function newScan() {
  return task(L("扫描位置", "Scan location"), () => invoke("new_scan"), {
    after(data) {
      invalidate();
      ui.retry = false;
      ui.recent = data;
      render();
    },
  });
}

function clearRecent() {
  const close = () => modal.close();
  const clear = () => task(L("清空最近扫描", "Clear recent folders"), () => invoke("clear_recent"), {
    after() {
      ui.recent = { roots: [], available: true };
      renderContent();
    },
  });
  showModal(L("清空最近扫描列表？", "Clear recent folders?"),
    div("modal-body", hint(L("仅移除欢迎页上的目录快捷入口。文件、历史和清理日志都会保留。",
      "This removes folder shortcuts from the start page. Your files, scan history and cleanup journal stay in place."))),
    [btn(L("取消", "Cancel"), close), btn(L("清空列表", "Clear list"), clear, "primary")], close);
}

function openJournal(source) {
  return task(title("journal"), () => ui.demo
    ? { root: ui.data.root, rows: ui.demo.journal, windows: false, epoch: 0 }
    : invoke("journal", { source }), {
    after(log) {
      if (!log) return;
      ui.log = log;
      ui.rows = log.rows;
      ui.page = "journal";
      render();
    },
  });
}

function openSystem(page) {
  if (ui.demo || !(page === "trash" || (page === "apps" && ui.windows))) return;
  return task(L("打开系统工具", "Opening system tool"), () => invoke("open_system", { page }));
}

function canRequestExit(item) {
  return !ui.windows && !ui.demo && !readOnly() && ui.page === "project" && ui.data && !ui.data.external &&
    ui.data.items.get(item.id) === item && item.restore && Number(item.tier) === 1 &&
    item.path && item.action.delete?.path === item.path && item.id === "art:" + item.path &&
    [".venv", "venv", "node_modules", "target", ".build"].includes(item.path.split(/[\\/]/).at(-1));
}

function requestExit(item) {
  if (ui.stale || ui.busy || modal.open || !canRequestExit(item) || !ui.picked.has(item.id)) return;
  // The report index includes guides. It identifies a row, never an executable or PID.
  const selection = { epoch: ui.data.epoch, index: [...ui.data.items.keys()].indexOf(item.id) };
  return task(L("正在核对占用程序", "Checking running programs"), async () => {
    if (ui.stale) return false;
    try {
      return await invoke("request_close", { selection });
    } catch (error) {
      throw new Error(L("没有可安全请求退出的程序，或本次请求无法完成。请手动检查。 ",
        "No eligible program was found or the request could not be completed. Check manually. ") + String(error));
    }
  }, { stop: true, async after(sent) {
    if (sent !== true) return;
    invalidate();
    await scan("scan");
    const close = () => modal.close();
    showModal(L("已发送退出请求", "Exit requested"),
      div("modal-body", hint(L("程序可能仍在运行。未执行清理。如需清理，请确认程序已退出并重新预演。",
        "The program may still be running. No cleanup was performed. Check that it exited and review cleanup again."))),
      [btn(L("完成", "Done"), close, "primary")], close);
  } });
}

function restoreEntry(recovery) {
  if (!ui.log || recovery.restored || !/^\d+$/.test(recovery.id) || !Number.isSafeInteger(Number(recovery.id))) return;
  const epoch = ui.log.epoch;
  const label = L("还原到原位置", "Restore to original location");
  const start = () => task(label, async () => {
    if (ui.demo) return ui.demo.restore(recovery);
    try {
      return await invoke("restore_entry", { epoch, index: Number(recovery.id), zh: ui.zh });
    } catch (error) {
      // A failed restore can leave a partial outcome. Keep the journal visible
      // without allowing cleanup against the prior snapshot.
      ui.stale = Boolean(ui.data);
      showFreshness();
      throw error;
    }
  }, { stop: !ui.demo, after(row) {
    if (!row) return;
    const done = async () => {
      modal.close();
      if (ui.demo) await scan("scan");
      else {
        invalidate();
        ui.retry = false;
        render();
      }
      return openJournal("reload");
    };
    showModal(L("还原结果", "Restore result"), div("modal-body", outcome(row)),
      [btn(L("查看日志", "View journal"), done, "primary")], done);
  } });
  if (!ui.demo) return start();
  const close = () => modal.close();
  showModal(label, div("modal-body", pathText(recovery.path), hint(L("仅演示，不会操作真实文件。", "Demo only. No real files will change."))),
    [btn(L("取消", "Cancel"), close), btn(L("模拟还原", "Simulate restore"), start, "primary")], close);
}

function verifyUpdate() {
  if (ui.demo || !ui.version?.trusted) return;
  return task(L("选择并检查本地发布包", "Choose and verify a local release"),
    () => invoke("check_update", { verify: true }), {
      after(checked) {
        if (!checked) return;
        const body = div("modal-body",
          elt("strong", "", checked.archive + " · " + size(checked.bytes)),
          hint("SHA-256"), pathText(checked.sha256),
          hint(L("签名已验证。未安装或运行任何文件。", "Signature verified. No files were installed or launched.")));
        const close = () => modal.close();
        const actions = [btn(L("完成", "Done"), close)];
        if (Number.isSafeInteger(checked.ticket)) {
          body.append(hint(L("暂存会再次验签并解包到你选定位置下的新目录，不会替换正在运行的程序。",
            "Staging verifies the release again and extracts it into a new folder. The running app stays in place.")));
          actions.push(btn(L("选择暂存位置", "Choose staging folder"), () => stageUpdate(checked.ticket), "primary"));
        }
        showModal(L("验签成功", "Verified") + " · " + checked.version, body, actions, close);
      },
    });
}

function stageUpdate(ticket) {
  if (ui.demo || !ui.version?.trusted) return;
  return task(L("验证并暂存", "Verify and stage"), () => invoke("stage_update", { ticket, zh: ui.zh }), {
    after(staged) {
      if (!staged) return;
      const close = () => modal.close();
      showModal(L("已暂存", "Staged") + " · " + staged.version,
        div("modal-body", pathText(staged.directory), hint(L("已解包到新目录，未安装、替换或启动。", "Extracted to a new directory. No installation, replacement or launch."))),
        [btn(L("完成", "Done"), close, "primary")], close);
    },
  });
}

function openPage(stack, offset) {
  const node = stack.at(-1).node;
  return task(title("map"), () => ui.demo ? ui.demo.listing(node) :
    invoke("listing", { epoch: ui.data.epoch, node, offset }), {
    after(data) {
      ui.listing = data;
      ui.offset = offset;
      ui.stack = stack;
      ui.page = "map";
      render();
    },
  });
}

function setDemo(enabled) {
  return task(L("切换模式", "Switching mode"), () => invoke("set_demo", { enabled }), {
    after() {
      resetUpdates();
      invalidate();
      ui.retry = false;
      ui.recent = null;
      ui.demo = enabled ? createDemo(ui.zh) : null;
      if (enabled) return scan("scan");
      return newScan();
    },
  });
}

function invalidate() {
  ui.data = null;
  ui.log = null;
  ui.rows = [];
  ui.recent = null;
  ui.listing = null;
  ui.disks = null;
  ui.stack = [];
  ui.picked.clear();
  ui.manual = false;
  ui.page = "overview";
  ui.retry = true;
  ui.monitoring = null;
  ui.stale = false;
}

function scanStatus() {
  const info = div("scan-progress");
  const bar = elt("progress");
  bar.setAttribute("aria-label", L("正在扫描", "Scanning"));
  const status = div("scan-totals", hint(L("正在读取目录…", "Reading directories…")));
  status.setAttribute("aria-live", "polite");
  info.append(bar, status);
  const update = summary => {
    status.replaceChildren(
      div("", hint(L("文件名数", "File names")), elt("strong", "", count(summary.files))),
      div("", hint(L("子目录", "Subfolders")), elt("strong", "", count(summary.directories))),
      div("", hint(L("已分配", "Allocated")), amount(summary.allocated_bytes, "compact")));
  };
  return { info, update };
}

function scan(command, args = {}) {
  if (command === "refresh_events" && readOnly()) return;
  const meter = scanStatus();
  return task(command === "choose_folder" ? L("选择并扫描文件夹", "Choose and scan folder") :
    L("正在扫描与识别…", "Scanning and recognizing…"), async () => {
    try {
      const request = { zh: ui.zh, days: ui.days, ...args };
      if (!ui.demo && command !== "refresh_events") {
        if (!window.__TAURI__?.core?.Channel) throw new Error(L("请在桌面应用中打开。", "Open this page in the desktop app."));
        request.progress = new window.__TAURI__.core.Channel();
        request.progress.onmessage = meter.update;
      }
      let result = ui.demo ? ui.demo.scan(args.disk) : await invoke(command, request);
      if (result?.demo) {
        ui.demo = createDemo(ui.zh);
        result = ui.demo.scan();
      }
      // A cancelled native picker leaves the previous report and selection intact.
      if (result === null && command !== "scan") return;
      const recent = result?.welcome ? result : null;
      if (recent) result = null;
      const next = result && Disk.decode(result);
      const retain = next && command === "scan" && !readOnly() && ui.manual && next.root === ui.data?.root;
      const previous = [...ui.picked];
      invalidate();
      ui.recent = recent;
      ui.retry = false;
      ui.data = next;
      if (readOnly()) resetUpdates();
      ui.lastScan = Date.now();
      if (command !== "refresh_events") ui.lastFullScan = ui.lastScan;
      if (next) {
        ui.windows = Boolean(next.windows);
        ui.recent = null;
      }
      if (next && !readOnly()) {
        if (next.recentError) showError(L("无法保存最近扫描目录。", "Could not save this recent folder."));
        if (next.watch) {
          ui.monitoring = next.watch;
          ui.stale = next.watch.changed;
        } else if (ui.auto) await watch(true);
        ui.manual = Boolean(retain);
        ui.picked = retain ? new Set(previous.filter(id => next.items.has(id) && Disk.selectable(next.items.get(id))))
          : Disk.initialSelection(next.items);
      }
      render();
    } catch (error) {
      invalidate();
      render();
      throw error;
    }
  }, { stop: true, content: meter.info });
}

function preview() {
  if (!ui.picked.size || !ui.data || ui.stale || readOnly()) return;
  const ids = [...ui.picked];
  return task(L("正在复核选择", "Checking selection"), () => {
    if (ui.demo) {
      const items = ids.map(id => ui.data.items.get(id));
      return { items, warnings: [], freed: "0", recycledBytes: Disk.sum(items, "bytes").toString(), linkedBytes: "0" };
    }
    return invoke("preview", { epoch: ui.data.epoch, ids });
  }, { after: reviewPlan });
}

function reviewPlan(plan) {
  if (readOnly()) return;
  const body = div("modal-body", pathText(ui.data.root));
  const trash = plan.items.filter(i => Disk.trashOnly(i.action));
  const other = plan.items.filter(i => !Disk.trashOnly(i.action));
  if (ui.demo) body.append(div("demo", L("演示 · 不会更改文件", "Demo · No files will change")));
  const summary = div("plan-totals", div("", hint(L("预计立即释放", "Immediate savings")), amount(plan.freed)));
  if (plan.recycledBytes !== undefined && (trash.length || BigInt(plan.recycledBytes) > 0n)) {
    summary.append(div("", hint(L("移入回收站的占用", "Moving to Trash")), amount(plan.recycledBytes)));
  }
  if (other.length) summary.append(div("danger", hint(L("含不可撤销操作", "Irreversible actions")), elt("strong", "", other.length)));
  body.append(summary);
  if (BigInt(plan.linkedBytes ?? "0") > 0n) {
    body.append(div("warning", L("其中 ", "Of this, "), size(plan.linkedBytes),
      L(" 仍有其他硬链接引用，清空回收站也不会释放这部分空间。",
        " still has hard links elsewhere. Emptying the Trash will not free those bytes.")));
  }
  if (plan.expiresAt) body.append(hint(L("预演有效至 ", "Review expires ") + stamp(plan.expiresAt)));
  for (const w of plan.warnings) body.append(div("warning", w));
  if (other.length) {
    body.append(div("danger", L("以下操作可能永久移除数据，无法从回收站还原。",
      "These actions can permanently remove data outside the Trash.")));
    for (const item of other) body.append(itemView(item, true));
  }
  if (trash.length) {
    body.append(div("safe", L("移入回收站后仍占用空间。上方回收占用已对硬链接去重。",
      "Trash still uses space. The total above counts hard-linked files once.")));
    for (const item of trash) body.append(itemView(item, true));
  }
  function discard() {
    modal.close();
    if (!ui.demo) return task(L("取消预演", "Cancelling preview"), () => invoke("discard_preview"));
  }
  const agree = btn(ui.demo ? L("模拟执行", "Simulate") : L("确认执行", "Confirm cleanup"), () => execute(plan), "primary");
  agree.id = "confirm-action";
  agree.disabled = plan.items.length === 0 || other.length > 0;
  if (other.length) {
    const consent = elt("input");
    consent.type = "checkbox";
    consent.onchange = () => { agree.disabled = !consent.checked || ui.stale || readOnly(); };
    body.append(elt("label", "row danger consent", consent, L("我已核对不可撤销的操作", "I reviewed the irreversible actions")));
  }
  showModal(L("预演清理", "Review cleanup") + " · " + plan.items.length, body,
    [btn(L("取消", "Cancel"), discard), agree], discard);
  showFreshness();
}

async function execute(plan) {
  if (ui.stale || ui.busy || !ui.data || readOnly()) return;
  const progress = elt("progress");
  progress.max = plan.items.length;
  progress.value = 0;
  const status = hint(L("正在复核…", "Rechecking…"));
  const body = div("modal-body", progress, status);
  const update = row => {
    progress.value++;
    status.textContent = progress.value + " / " + progress.max + " · " + row.label;
    body.append(outcome(row));
    body.scrollTop = body.scrollHeight;
  };
  const heading = ui.demo ? L("模拟清理", "Simulating") : L("清理", "Cleanup");
  return task(heading, async () => {
    try {
      if (ui.demo) return await ui.demo.run(plan, update, ui.signal.signal);
      const channel = new window.__TAURI__.core.Channel();
      channel.onmessage = update;
      return await invoke("confirm", { epoch: ui.data.epoch, planId: plan.planId, progress: channel });
    } catch (error) {
      invalidate();
      render();
      throw error;
    }
  }, {
    stop: true, content: body,
    after(rows) {
      if (rows === null) return;
      invalidate();
      render();
      const done = rows.filter(row => row.status === "done").length;
      const results = div("modal-body", hint(L("完成 ", "Completed ") + done + " / " + plan.items.length));
      if (rows.length < plan.items.length) results.append(hint(L("未运行 ", "Not run ") + (plan.items.length - rows.length)));
      for (const row of rows) results.append(outcome(row));
      const refresh = () => { modal.close(); return scan("scan"); };
      showModal(heading + " · " + L("结果", "Results"), results, [btn(L("完成并刷新", "Done and refresh"), refresh, "primary")], refresh);
    },
  });
}

document.addEventListener("keydown", event => {
  if (event.key === "F5" || (event.ctrlKey && event.key.toLowerCase() === "r")) {
    event.preventDefault();
    if (!event.repeat && !ui.busy && !modal.open && (ui.data || ui.retry)) scan("scan");
  }
});
setInterval(async () => {
  if (!ui.auto || ui.demo || !ui.data || ui.data.external || readOnly() || ui.busy || ui.poll) return;
  if (ui.monitoring?.active && !ui.stale) {
    ui.poll = watch(null);
    await ui.poll;
    ui.poll = null;
  }
  if (ui.manual || ui.busy || modal.open || ui.page !== "overview") return;
  const age = Date.now() - ui.lastScan;
  if (Date.now() - ui.lastFullScan >= 60000) scan("scan");
  else if (ui.stale && age >= 5000) scan("refresh_events", { epoch: ui.data.epoch });
}, 2500);

applyTheme();
render();
scan("scan");
