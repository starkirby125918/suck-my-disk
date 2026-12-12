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
};
const modal = byId("modal");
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
  if (ui.demo) ui.demo = createDemo(ui.zh);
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
  warning.hidden = !ui.stale;
  if (!ui.stale) return;
  const changed = L("磁盘内容已变化。重新扫描后才能预演清理。", "Files changed. Rescan before reviewing cleanup.");
  warning.replaceChildren(text(changed, "grow"), btn(L("重新扫描", "Rescan"), () => scan("scan"), "link"));
  for (const b of document.querySelectorAll("[data-preview]")) b.disabled = true;
  const agree = byId("confirm-action");
  if (modal.open && agree && !agree.disabled) {
    agree.disabled = true;
    byId("modal-title").after(div("warning", changed));
  }
}

async function watch(enabled) {
  const snapshot = ui.data;
  if (!snapshot || snapshot.external || ui.demo) return;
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
  if (ui.busy || modal.open) return;
  showError(null);
  if (key === "map") return openPage([{ node: 0, name: ui.data.root }], 0);
  if (key === "settings" && !ui.demo && !ui.version) {
    return task(title(key), () => invoke("check_update", { verify: false }), {
      after(info) {
        ui.version = info;
        ui.page = key;
        render();
      },
    });
  }
  if (key === "history" || key === "journal" || key === "disks") {
    return task(title(key), () => {
      if (ui.demo) return ui.demo[key];
      if (key === "disks") return invoke("volumes");
      return invoke("records", { epoch: ui.data.epoch, history: key === "history" });
    }, { after(rows) {
      if (key === "disks") ui.disks = rows;
      else if (key === "history") {
        ui.rows = rows.slice().sort((a, b) => a.day.localeCompare(b.day));
        ui.metric = "scanned";
        ui.day = ui.rows.length - 1;
      } else ui.rows = rows;
      ui.page = key;
      render();
    } });
  }
  ui.page = key;
  render();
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
        showModal(L("验签成功", "Verified") + " · " + checked.version, body,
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
      ui.data = null;
      ui.picked.clear();
      ui.manual = ui.retry = false;
      ui.page = "overview";
      ui.demo = enabled ? createDemo(ui.zh) : null;
      if (enabled) return scan("scan");
      render();
    },
  });
}

function invalidate() {
  ui.data = null;
  ui.picked.clear();
  ui.manual = false;
  ui.page = "overview";
  ui.retry = true;
  ui.monitoring = null;
  ui.stale = false;
}

function scan(command, args = {}) {
  return task(command === "choose_folder" ? L("选择并扫描文件夹", "Choose and scan folder") :
    L("正在扫描与识别…", "Scanning and recognizing…"), async () => {
    try {
      let result = ui.demo ? ui.demo.scan(args.disk) : await invoke(command, { zh: ui.zh, days: ui.days, ...args });
      if (result?.demo) {
        ui.demo = createDemo(ui.zh);
        result = ui.demo.scan();
      }
      // A cancelled native picker leaves the previous report and selection intact.
      if (result === null && command !== "scan") return;
      const next = result && Disk.decode(result);
      const retain = next && command === "scan" && ui.manual && next.root === ui.data?.root;
      const previous = [...ui.picked];
      invalidate();
      ui.retry = false;
      ui.data = next;
      ui.lastScan = Date.now();
      if (command !== "refresh_events") ui.lastFullScan = ui.lastScan;
      if (next) {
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
  }, { stop: true });
}

function preview() {
  if (!ui.picked.size || !ui.data || ui.stale) return;
  const ids = [...ui.picked];
  return task(L("正在复核选择", "Checking selection"), () => {
    if (ui.demo) return { items: ids.map(id => ui.data.items.get(id)), warnings: [], freed: "0" };
    return invoke("preview", { epoch: ui.data.epoch, ids });
  }, { after: reviewPlan });
}

function reviewPlan(plan) {
  const body = div("modal-body", pathText(ui.data.root));
  const trash = plan.items.filter(i => Disk.trashOnly(i.action));
  const other = plan.items.filter(i => !Disk.trashOnly(i.action));
  if (ui.demo) body.append(div("demo", L("演示 · 不会更改文件", "Demo · No files will change")));
  body.append(hint(L("预计释放 ", "Estimated release ") + size(plan.freed)));
  if (plan.expiresAt) body.append(hint(L("预演有效至 ", "Review expires ") + stamp(plan.expiresAt)));
  for (const w of plan.warnings) body.append(div("warning", w));
  if (other.length) {
    body.append(div("danger", L("以下操作可能永久移除数据，无法从回收站还原。",
      "These actions can permanently remove data outside the Trash.")));
    for (const item of other) body.append(itemView(item, true));
  }
  if (trash.length) {
    body.append(div("safe", L("移入回收站，清空后才可能腾出空间", "Move to Trash. Space may return when emptied.")));
    for (const item of trash) body.append(itemView(item, true));
  }
  function discard() {
    modal.close();
    if (!ui.demo) return task(L("取消预演", "Cancelling preview"), () => invoke("discard_preview"));
  }
  const agree = btn(ui.demo ? L("模拟执行", "Simulate") : L("确认执行", "Confirm cleanup"), () => execute(plan), "primary");
  agree.id = "confirm-action";
  agree.disabled = plan.items.length === 0;
  showModal(L("预演清理", "Review cleanup") + " · " + plan.items.length, body,
    [btn(L("取消", "Cancel"), discard), agree], discard);
  showFreshness();
}

async function execute(plan) {
  if (ui.stale) return;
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
  if (!ui.auto || ui.demo || !ui.data || ui.data.external || ui.busy || ui.poll) return;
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
