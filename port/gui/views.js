"use strict";

const byId = id => document.getElementById(id);
const L = (zh, en) => ui.zh ? zh : en;
const size = Disk.size;
const count = n => BigInt(n).toLocaleString(ui.zh ? "zh-CN" : "en");
const exact = n => count(n) + " B";
const stamp = iso => new Date(iso).toLocaleString(ui.zh ? "zh-CN" : "en");
const elt = (tag, css, ...children) => {
  const node = document.createElement(tag);
  if (css) node.className = css;
  node.append(...children.filter(v => v !== null && v !== undefined));
  return node;
};
const div = (css, ...children) => elt("div", css, ...children);
const text = (value, css = "") => elt("span", css, value);
const hint = value => elt("p", "muted", value);
const btn = (label, callback, css = "", title) => {
  const b = elt("button", css, label);
  b.type = "button";
  if (title) {
    b.title = title;
    b.setAttribute("aria-label", title);
  }
  b.onclick = callback;
  return b;
};
function pathText(path) {
  const node = elt("bdi", "path", path);
  node.title = path;
  return node;
}
function amount(n, css = "") {
  const [number, unit] = size(n).split(" ");
  const node = text(number, "amount " + css);
  node.append(" ", text(unit, "unit"));
  node.title = exact(n);
  return node;
}

const symbols = {
  home: "M3 10l9-8 9 8v11h-6v-7H9v7H3z",
  plus: "M12 4v16M4 12h16",
  rewind: "M4 4v6h6M5 10a8 8 0 1 1 1 8M12 8v5l3 1",
  overview: "M3 17a10 10 0 1 1 18 0M12 14l5-6M6 12h1m10 1h1M4 19h16",
  project: "m3 18 12-12m-4-3 10 10-3 3-10-10 3-3Zm-5 12 3 3-6 4-1-2Z",
  media: "M3 4h18v16H3zM7 4v16m10 0V4M3 9h4m10 0h4M3 15h4m10 0h4M7 12h10",
  devCache: "m12 2 9 5v10l-9 5-9-5V7l9-5Zm0 20V12L3 7m9 5 9-5M8 5l9 5",
  model: "M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3M19 9h3m-3 6h3",
  largeFile: "M12 8a3 3 0 1 1 0-6 3 3 0 0 1 0 6ZM6 9h12l3 12H3Z",
  app: "M3 5h18v14H3zM3 9h18M6 7h.1m2.9 0h.1",
  appData: "m12 3 10 5-10 5L2 8Zm-10 9 10 5 10-5M2 16l10 5 10-5",
  browser: "M12 2a10 10 0 1 1 0 20 10 10 0 1 1 0-20ZM2 12h20M12 2Q3 12 12 22Q21 12 12 2Z",
  system: "M4 4h16v16H4zM8 9h8M8 13h5M8 17h2",
  map: "M3 3h18v18H3zM12 3v18M3 13h9m0-4h9m-9 7h9",
  history: "M3 3v18h18M6 15l5-6 4 3 6-7",
  journal: "M6 3h14v18H6ZM3 7h4m-4 5h4m-4 5h4M10 8h6m-6 4h6m-6 4h4",
  disks: "M3 13h18v6H3ZM3 13l3-8h12l3 8m-5 3h2",
  settings: "M3 7h3m4 0h11M3 17h11m4 0h3M6 7a2 2 0 1 0 4 0 2 2 0 0 0-4 0Zm8 10a2 2 0 1 0 4 0 2 2 0 0 0-4 0Z",
  folder: "M2 19V5h7l2 3h11v11ZM2 11h20",
  file: "M5 2h9l5 5v15H5zM14 2v6h5",
  refresh: "M20 10a8.5 8.5 0 1 0-.7 7M20 4v6h-6",
  moon: "M21 14a9.5 9.5 0 1 1-11-11 8 8 0 0 0 11 11Z",
  sun: "M8 12a4 4 0 1 0 8 0 4 4 0 0 0-8 0ZM12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.4 1.4m11.2 11.2L19 19M5 19l1.4-1.4M17.6 6.4 19 5",
  next: "m9 5 7 7-7 7",
  review: "m5 12 4 4L19 5M2 19h20",
  close: "m6 6 12 12M6 18 18 6",
};

function icon(name, css = "") {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const path = document.createElementNS(svg.namespaceURI, "path");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "icon " + css);
  svg.setAttribute("aria-hidden", "true");
  path.setAttribute("d", symbols[name] ?? symbols.file);
  svg.append(path);
  return svg;
}

function title(key) {
  return ({
    overview: L("概览", "Overview"), project: L("项目", "Projects"), media: L("作品", "Media"),
    devCache: L("开发缓存", "Dev caches"), model: L("模型", "Models"), largeFile: L("大文件", "Large files"),
    app: L("应用", "Apps"), appData: L("应用数据", "App data"), browser: L("浏览器", "Browsers"),
    system: L("系统", "System"), map: L("空间地图", "Disk map"), history: L("时间线", "Timeline"),
    journal: L("清理日志", "Journal"), disks: L("本地和外接卷", "Volumes"), settings: L("设置", "Settings"),
  })[key] ?? key;
}

function navButton(key) {
  const button = btn(icon(key, key), () => navigate(key), "nav");
  button.append(text(title(key)));
  if (ui.page === key) button.setAttribute("aria-current", "page");
  const group = ui.data?.groups.get(key);
  if (group?.length) button.append(text(size(Disk.sum(group, "bytes")), "badge"));
  return button;
}

function renderFrame() {
  const data = ui.data;
  const demo = ui.demo;
  const nav = [navButton("overview")];
  if (data) {
    const types = data.external ? ["project", "media"] : Disk.kinds;
    nav.push(div("section", L("分类", "Categories")), ...types.map(navButton));
    nav.push(div("section", L("透视", "Explore")), navButton("map"));
    if (!readOnly()) nav.push(navButton("history"));
  }
  nav.push(navButton("journal"), navButton("disks"));
  byId("nav").replaceChildren(...nav);
  byId("preferences").replaceChildren(navButton("settings"));

  const toolbar = byId("toolbar");
  const root = ui.page === "journal" ? ui.log?.root : data?.root;
  toolbar.replaceChildren(div("grow", elt("h1", "", title(ui.page)), root ? pathText(root) : null));
  if (demo) {
    toolbar.append(btn(L("退出演示", "Exit demo"), () => setDemo(false), "demo"));
  } else if (data || ui.retry || ui.page !== "overview") {
    const choose = L("新扫描", "New scan");
    const b = btn(icon("plus"), newScan, "choose", choose);
    b.append(text(choose));
    toolbar.append(b);
    if (ui.page !== "journal" && (data || ui.retry)) toolbar.append(btn(icon("refresh"), () => scan("scan"), "plain", L("重新扫描", "Rescan") + " (F5)"));
  }
  toolbar.append(btn(L("English", "中文"), toggleLanguage, "plain"));
  toolbar.append(btn(icon(dark() ? "sun" : "moon"), toggleTheme, "plain", L("切换明暗主题", "Switch theme")));
  byId("selection").hidden = true;
}

function message(symbol, heading, description, ...actions) {
  return div("message", icon(symbol), elt("h2", "", heading), hint(description), ...actions);
}

function welcome() {
  if (ui.retry) return message("refresh", L("扫描未完成", "Scan unavailable"),
    L("请重试，或选择其他文件夹。", "Try again or choose a different folder."),
    btn(L("重新扫描", "Rescan"), () => scan("scan"), "primary"),
    btn(L("选择文件夹", "Choose folder"), () => scan("choose_folder")));
  function location(symbol, label, description, open) {
    const button = btn(icon(symbol), open, "location", label);
    button.append(div("grow", elt("strong", "", label), hint(description)), icon("next"));
    return button;
  }
  const view = div("start-page",
    div("start-hero", div("grow",
      elt("h2", "", L("从哪里开始扫描？", "Where would you like to scan?")),
      hint(L("扫描报告只保存在本机。清理前可逐项核对，再决定是否执行。",
        "Reports stay on this computer. You can review each item before confirming any changes."))),
      div("start-mark", icon("map"))),
    div("locations",
      location("home", L("扫描主目录", "Scan home folder"), L("查看个人文件、开发项目和缓存", "Personal files, projects and caches"), () => scan("scan_home")),
      location("folder", L("选择文件夹", "Choose folder"), L("只检查你选择的本地目录", "Scan a specific local folder"), () => scan("choose_folder"))));
  if (ui.recent?.roots?.length) {
    const epoch = ui.recent.epoch;
    const recent = div("recent",
      div("row spread", elt("h3", "", L("最近扫描", "Recently scanned")), btn(L("清空列表", "Clear list"), clearRecent, "link")));
    for (const [index, path] of ui.recent.roots.entries()) {
      const b = btn(icon("rewind"), () => scan("scan_recent", { epoch, index }), "recent-folder");
      b.append(pathText(path), icon("next"));
      recent.append(b);
    }
    view.append(recent);
  } else if (ui.recent?.available === false) {
    view.append(hint(L("最近扫描列表暂时不可用。", "Recent folders are unavailable.")));
  }
  view.append(div("row wrap start-actions",
    btn(L("使用离线演示数据", "Try an offline demo"), () => setDemo(true), "link"),
    btn(L("查看文件夹的清理日志", "Open a folder’s journal"), () => openJournal("choose"), "link")));
  return view;
}

function usageBar(segments, total) {
  const bar = div("bar");
  const legend = div("legend");
  for (const [kind, name, n] of segments) {
    const span = text("", kind);
    span.style.width = (100 * Disk.ratio(n, total)) + "%";
    span.title = name + " · " + exact(n);
    bar.append(span);
    legend.append(div("row", text("", "dot " + kind), name, text(size(n), "numeric")));
  }
  return div("usage", bar, legend);
}

function overview() {
  const { report, groups, summary, external } = ui.data;
  const total = BigInt(report.volumeTotal), free = BigInt(report.volumeFree);
  const used = total > free ? total - free : 0n;
  const allocated = BigInt(summary.allocated_bytes);
  const partial = +summary.errors || +summary.skipped;
  const headline = div("row spread",
    div("", hint(L("卷可用空间", "Free on volume")), amount(free, "hero")),
    div("right muted", div("", L("容量 ", "Capacity "), size(total)), div("", L("已用 ", "Used "), size(used)),
      div("row", text("", "dot " + (partial ? "devCache" : "fresh")), stamp(report.createdAt))));
  const segments = allocated <= used ? [
    ["project", L("扫描范围", "Scanned"), allocated],
    ["rest", L("其他已用", "Other used"), used - allocated],
  ] : [["rest", L("已用", "Used"), used]];
  segments.push(["free", L("可用", "Free"), free]);
  const view = div("stack", headline, usageBar(segments, total));
  if (ui.auto && !ui.demo && !external && !readOnly()) view.append(hint(watchLabel()));
  if (partial) view.append(div("warning", L("部分结果", "Partial results"), " · ",
    count(summary.skipped), L(" 项跳过", " skipped"), " · ", count(summary.errors), L(" 个错误", " errors")));
  if (external) view.append(hint(L("整卷模式仅识别项目和作品。", "Whole-volume mode recognizes projects and media.")));
  if (ui.demo) view.append(div("demo", L("离线演示 · 所有结果和清理均为模拟。", "Offline demo · Synthetic results and simulated cleanup.")));
  const totals = div("totals");
  for (const [key, label] of [
    ["allocated_bytes", L("已分配", "Allocated")], ["logical_bytes", L("逻辑大小", "Logical size")],
    ["files", L("文件名数", "File names")], ["unique_files", L("独立文件", "Unique files")],
    ["directories", L("子文件夹", "Subfolders")],
  ]) {
    const v = summary[key], bytes = key.endsWith("_bytes");
    const block = div("", hint(label), elt("strong", "", bytes ? size(v) : count(v)));
    if (bytes) block.append(text(exact(v), "fine"));
    totals.append(block);
  }
  view.append(totals);
  if (!+summary.files && !+summary.directories && !partial) view.append(hint(L("空文件夹", "Empty folder")));
  const review = readOnly()
    ? div("grow", elt("h2", "", L("只读报告", "Read-only report")),
      hint(L("可浏览分类和空间地图。保存成功后才能清理。", "Explore categories and the disk map. Rescan successfully to enable cleanup.")))
    : div("grow", elt("h2", "", selectedLabel()), selectionHint());
  view.append(div("review row spread", review,
    !readOnly() && ui.picked.size ? previewButton() : btn(L("查看空间地图", "Explore disk map"), () => navigate("map"), "primary")));
  const cards = div("cards");
  for (const [key, things] of groups) {
    if (external && !["project", "media"].includes(key)) continue;
    const b = btn(div("row", icon(key, key), text(title(key), "grow"), icon("next")), () => navigate(key), "card");
    let label = L(things.length + " 组", things.length + (things.length === 1 ? " group" : " groups"));
    if (!readOnly()) {
      const actions = things.flatMap(t => t.items).filter(Disk.selectable);
      label += " · " + actions.length + L(" 项可选", " selectable");
    }
    b.append(amount(Disk.sum(things, "bytes")), hint(label));
    cards.append(b);
  }
  view.append(cards, hint(L(
    "已分配空间按文件身份去重，逻辑大小按文件名计算。类别和共享区段可能重叠。移入回收站不会立即腾出空间。",
    "Allocated size counts hard links once. Logical size counts each name. Categories and shared blocks can overlap. Trash still uses space.")));
  return view;
}

function actionLabel(item) {
  if (!Disk.selectable(item)) return L("指引", "Guide");
  if (Disk.trashOnly(item.action)) return L("移入回收站", "Move to Trash");
  if (+item.tier === 4) return L("永久清除", "Erase permanently");
  return ({
    command: L("运行工具", "Run tool"),
    compound: L("组合操作", "Multiple actions"),
    erase: L("永久清除", "Erase permanently"),
  })[Disk.actionType(item.action)] ?? L("直接删除", "Delete permanently");
}

function actionDetails(action) {
  if (action.compound) return action.compound.actions.flatMap(actionDetails);
  if (action.command) return [action.command.argv.map(arg => JSON.stringify(arg)).join(" "), action.command.cwd].filter(Boolean);
  if (action.deleteAll) return action.deleteAll.paths;
  return [action.trash?.path ?? action.delete?.path ?? action.erase?.db].filter(Boolean);
}

function itemView(item, review = false) {
  const allowed = !readOnly() && Disk.selectable(item);
  const badge = text(readOnly() ? L("只读", "Read-only") : actionLabel(item),
    "pill " + (!allowed ? "" : Disk.trashOnly(item.action) ? "safe" : "danger"));
  const info = div("grow", div("row wrap", elt("strong", "", item.label), badge), hint(item.reason));
  if (item.path) info.append(pathText(item.path));
  if (item.restore) info.append(hint(L("恢复方式 · ", "Recovery · ") + item.restore));
  for (const warning of item.warnings) info.append(div("warn", warning));
  if (review) {
    for (const detail of actionDetails(item.action)) {
      if (detail !== item.path) info.append(pathText(detail));
    }
  }
  const value = item.records != null ? count(item.records) + L(" 条", " records") : size(item.bytes);
  const row = div("item row", info, text(value, "numeric"));
  if (!review && allowed) {
    const box = elt("input");
    box.type = "checkbox";
    box.checked = ui.picked.has(item.id);
    box.setAttribute("aria-label", item.label);
    if (ui.windows && !ui.demo && ui.page === "project" && item.restore) {
      info.append(hint(L("管理员模式不会关闭占用程序。请保存工作并手动退出相关程序。",
        "In administrator mode, save your work and close any programs using this folder yourself.")));
    } else if (canRequestExit(item)) {
      const control = div("close-program",
        hint(L("仅可请求此目录内可核实的独立程序退出。请先保存工作。退出后不会自动清理。",
          "Only verified executables in this folder can be asked to exit. Save your work first. No cleanup runs automatically.")),
        btn(L("请求退出占用程序", "Request program exit"), () => requestExit(item), "link"));
      info.append(control);
      box.showExit = () => { control.hidden = !box.checked || ui.stale; };
      box.showExit();
    }
    box.onchange = () => {
      if (readOnly() || ui.data?.items.get(item.id) !== item) return;
      Disk.select(ui.data.items, ui.picked, item, box.checked);
      ui.manual = true;
      refreshChecks();
    };
    box.dataset.candidate = item.id;
    row.prepend(box);
  }
  return row;
}

function refreshChecks() {
  for (const box of document.querySelectorAll("[data-candidate]")) {
    box.checked = ui.picked.has(box.dataset.candidate);
    box.showExit?.();
  }
  renderSelection();
}

function category() {
  const key = ui.page;
  const all = ui.data.groups.get(key);
  const search = elt("input", "search");
  search.type = "search";
  search.placeholder = L("搜索名称或路径", "Search names or paths");
  search.setAttribute("aria-label", search.placeholder);
  const list = div("entries");
  function find() {
    const query = search.value.trim().toLowerCase();
    const matches = s => s?.toLowerCase().includes(query);
    const groups = all.filter(g => matches(g.title) || matches(g.path) ||
      g.items.some(i => matches(i.label) || matches(i.path)));
    list.replaceChildren();
    if (!groups.length) list.append(message(key, L("没有匹配项目", "No matches"),
      query ? L("请尝试其他名称或路径。", "Try another name or path.") :
      L("当前扫描范围中没有识别到这类项目。", "No entries in this category for the selected folder.")));
    more(list, groups, 40, (g, i) => {
      const header = div("grow", elt("strong", "", g.title));
      if (g.path) header.append(pathText(g.path));
      if (g.lastActive) header.append(hint([g.activitySource, stamp(g.lastActive)].filter(Boolean).join(" · ")));
      const summary = elt("summary", "row", icon("next"), header, amount(g.bytes, "compact"));
      const details = elt("details", "group", summary);
      if (g.detail) details.append(hint(g.detail));
      const candidates = query && !matches(g.title) && !matches(g.path)
        ? g.items.filter(item => matches(item.label) || matches(item.path)) : g.items;
      const load = () => {
        if (details.open && !details.dataset.loaded) {
          details.dataset.loaded = "1";
          more(details, candidates, 60, item => itemView(item));
        }
      };
      details.ontoggle = load;
      details.open = i < (query ? 10 : 3);
      load();
      return details;
    });
  }
  search.oninput = find;
  find();
  const content = div("stack", div("row spread wrap", div("", hint(L("分类占用", "Category size")),
    amount(Disk.sum(all, "bytes"), "large")), search));
  if (key === "app" && ui.windows && !ui.demo) content.append(div("row spread wrap",
    hint(L("请在 Windows 中管理安装过的应用。", "Manage installed software in Windows Settings.")),
    btn(L("打开已安装的应用", "Open Installed apps"), () => openSystem("apps"))));
  content.append(list);
  return content;
}

function more(container, rows, step, build, offset = 0) {
  const end = Math.min(rows.length, offset + step);
  for (let i = offset; i < end; i++) container.append(build(rows[i], i));
  if (end === rows.length) return;
  const button = btn(L("查看更多", "Show more") + " (" + (rows.length - end) + ")", () => {
    button.remove();
    more(container, rows, step, build, end);
  }, "link");
  container.append(button);
}

function selectedLabel() {
  return L("已选 " + ui.picked.size + " 项", ui.picked.size + " selected");
}

function selectionHint() {
  const rows = [...ui.picked].map(id => ui.data.items.get(id));
  if (!rows.length) return hint(L("预演时核对每一项的操作和预计释放量。", "Review each action and its estimate before making changes."));
  const total = size(Disk.sum(rows, "bytes"));
  const label = rows.every(row => Disk.trashOnly(row.action))
    ? L("立即释放 0 B", "Immediate savings 0 B")
    : L("立即释放量见预演", "See review for immediate savings");
  return hint(L("条目合计 ", "Item sizes ") + total + " · " + label);
}

function previewButton() {
  const b = btn(L("预演清理", "Review cleanup"), preview, "primary");
  b.dataset.preview = "1";
  b.disabled = ui.stale || readOnly();
  return b;
}

function renderSelection() {
  const bar = byId("selection");
  bar.hidden = !ui.data || readOnly() || !(Disk.kinds.includes(ui.page) || ui.page === "map");
  if (bar.hidden) return bar.replaceChildren();
  const review = previewButton();
  review.disabled = !ui.picked.size || ui.stale;
  bar.replaceChildren(div("grow", elt("strong", "", selectedLabel()), ui.picked.size ? selectionHint() : null),
    btn(L("恢复预选", "Reset"), () => {
      ui.picked = Disk.initialSelection(ui.data.items);
      ui.manual = false;
      refreshChecks();
    }, "link"),
    btn(L("清空选择", "Clear"), () => { ui.picked.clear(); ui.manual = true; refreshChecks(); }, "link"),
    review);
}

function diskMap() {
  const { rows, count: total } = ui.listing;
  const page = ui.stack.at(-1) ?? { node: 0, name: ui.data.root };
  const crumbs = div("row wrap crumbs");
  for (const [i, crumb] of ui.stack.entries()) {
    crumbs.append(btn(crumb.name, () => openPage(ui.stack.slice(0, i + 1), 0), "link"));
    if (i < ui.stack.length - 1) crumbs.append(icon("next"));
  }
  const view = div("stack", crumbs);
  const current = ui.data.paths.get(page.path);
  if (current) {
    const target = div("detail", elt("strong", "", L("此文件夹对应的清理项", "Cleanup items for this folder")));
    for (const item of current) target.append(itemView(item));
    view.append(target);
  }
  if (!rows.length) {
    view.append(hint(L("没有可显示的子项。", "No entries to display.")));
    return view;
  }
  const map = div("treemap");
  const detail = div("detail");
  const open = row => {
    if (row.isDir) return openPage([...ui.stack, row], 0);
    detail.replaceChildren(div("row spread", elt("strong", "", row.name), amount(row.bytes, "compact")),
      pathText(row.path ?? row.name), hint(L("逻辑大小 ", "Logical size ") + exact(row.logical)));
    const found = ui.data.paths.get(row.path);
    if (found) for (const i of found) detail.append(itemView(i));
    else detail.append(hint(L("没有匹配的清理项。", "No matching cleanup action.")));
    detail.scrollIntoView({ block: "nearest" });
  };
  const tiles = Disk.treemap(rows, 1000, 420);
  for (const [i, { row, x, y, w, h }] of tiles.entries()) {
    const b = btn(div("", row.name, div("", size(row.bytes))), () => open(row), "tile tone" + i % 6,
      row.name + " · " + exact(row.bytes));
    b.style.left = x / 10 + "%";
    b.style.top = y / 4.2 + "%";
    b.style.width = w / 10 + "%";
    b.style.height = h / 4.2 + "%";
    if (w < 80 || h < 48) b.firstChild.hidden = true;
    map.append(b);
  }
  if (tiles.length) view.append(map);
  view.append(hint(L("点击文件夹下钻，点击文件查看详情。方块面积仅比较本页，硬链接可能跨目录出现。",
    "Open folders to drill down or files for details. Areas compare this page only. Hard links may appear in multiple folders.")), detail);
  const list = div("rank");
  for (const row of rows) {
    const line = btn(icon(row.isDir ? "folder" : "file"), () => open(row), "row");
    line.append(text(row.name, "grow"), row.incomplete ? text(L("部分", "Partial"), "warn") : text(""), amount(row.bytes, "compact"));
    if (row.isDir) line.append(icon("next"));
    list.append(line);
  }
  const pager = div("row spread", text((ui.offset + 1) + "–" + (ui.offset + rows.length) + " / " + total, "grow"));
  if (ui.offset) pager.append(btn(L("上一页", "Previous"), () => openPage(ui.stack, Math.max(0, ui.offset - 100))));
  if (ui.offset + rows.length < total) pager.append(btn(L("下一页", "Next"), () => openPage(ui.stack, ui.offset + rows.length)));
  view.append(pager, list);
  return view;
}

function timeline() {
  const history = ui.rows;
  if (!history.length) return message("history", L("暂无历史记录", "No history yet"),
    L("有多次记录后可比较变化。", "Compare days after collecting more samples."));
  const index = ui.day;
  const current = history[index], prev = Disk.previousDay(history, index);
  const chart = div("chart");
  const metric = ui.metric ?? "scanned";
  const series = day => BigInt(day[metric] ?? day.categories[metric] ?? 0);
  const range = history.reduce((highest, day) => series(day) > highest ? series(day) : highest, 0n);
  for (const [i, day] of history.entries()) {
    const bar = div("column " + metric);
    bar.style.height = (Disk.ratio(series(day), range) * 100) + "%";
    const b = btn(div("bar-wrap", bar), () => { ui.day = i; renderContent(); }, "day", day.day + " · " + size(series(day)));
    b.append(text(day.day.slice(5)));
    if (index === i) b.setAttribute("aria-pressed", "true");
    chart.append(b);
  }
  const selector = elt("select", "metric");
  selector.setAttribute("aria-label", L("图表内容", "Chart series"));
  const available = new Set(history.flatMap(day => Object.keys(day.categories)));
  for (const key of ["scanned", "free", ...Disk.kinds.filter(k => available.has(k))]) {
    const name = key === "scanned" ? L("扫描占用", "Scanned") : key === "free" ? L("可用空间", "Free space") : title(key);
    const option = elt("option", "", name);
    option.value = key;
    option.selected = key === metric;
    selector.append(option);
  }
  selector.onchange = () => { ui.metric = selector.value; renderContent(); };
  const view = div("stack", div("row spread", selector, elt("strong", "", current.day + " · " + size(series(current)))), chart,
    div("row spread wrap", div("", hint(L("已扫描", "Scanned")), amount(current.scanned)),
      div("", hint(L("卷可用空间", "Free on volume")), amount(current.free))));
  const legend = div("legend");
  for (const [kind, bytes] of Object.entries(current.categories)) {
    legend.append(div("row", text("", "dot " + kind), title(kind), size(bytes)));
  }
  const caption = prev ? L("对比 ", "Compared with ") + prev.day : L("首次记录", "First recorded day");
  view.append(legend, elt("h2", "", caption));
  const changes = div("entries");
  more(changes, Disk.changes(history, index), 60, row => {
    const diff = !prev ? "" : row.previous == null ? L("新增", "New") : (row.delta > 0n ? "+" : "") + size(row.delta);
    return div("history-row row", icon(row.kind, row.kind), text(row.title, "grow"),
      text(row.bytes == null ? L("已不在", "Gone") : size(row.bytes)), text(diff, row.delta > 0n ? "warn" : "safe"));
  });
  view.append(changes);
  return view;
}

function outcome(row, canRestore = false) {
  const status = ({
    done: L("完成", "Done"), stopped: L("已停止", "Stopped"), skipped: L("跳过", "Skipped"), failed: L("失败", "Failed"),
    interrupted: L("中断，需核对", "Interrupted · Check files"), restored: L("已还原", "Restored"),
    review: L("已移动，请人工核对，不要重试", "Moved · Check manually, do not retry"),
  })[row.status] ?? row.status;
  const action = ({
    trash: L("移入回收站", "Move to Trash"), restore: L("还原", "Restore"), command: L("工具清理", "Tool cleanup"),
    erase: L("清除记录", "Erase records"), compound: L("组合操作", "Multiple actions"),
  })[row.action] ?? row.action;
  const change = BigInt(row.freeAfter) - BigInt(row.freeBefore);
  const entry = div("outcome", div("row wrap", elt("strong", "grow", row.label),
    text(status, ["done", "restored"].includes(row.status) ? "safe" : "warn")), hint(stamp(row.ts) + " · " + action));
  if (row.path) entry.append(pathText(row.path));
  if (row.message) entry.append(div("", row.message));
  if (row.restore) entry.append(hint(L("恢复方式 · ", "Recovery · ") + row.restore));
  entry.append(hint(L("卷可用空间变化 ", "Volume free space change ") + (change > 0n ? "+" : "") + size(change)));
  if (canRestore) {
    for (const recovery of row.recoveries ?? []) {
      const restore = recovery.restored ? text(L("已还原", "Restored"), "safe") :
        btn(L("还原到原位置", "Restore to original location"), () => restoreEntry(recovery), "link");
      entry.append(div("recover row wrap", div("grow", pathText(recovery.path)), restore));
    }
  }
  return entry;
}

function journal() {
  const view = div("entries");
  if (!ui.demo) {
    const toolbar = div("row wrap",
      btn(L("切换日志目录", "Choose journal folder"), () => openJournal("choose")),
      btn(L("刷新日志", "Refresh journal"), () => openJournal("reload")));
    toolbar.append(btn(L("打开回收站", ui.log.windows ? "Open Recycle Bin" : "Open Trash"), () => openSystem("trash"), "primary"));
    view.append(toolbar, hint(ui.log.windows ?
      L("没有还原凭据时，可在系统回收站核对原始路径并选择“还原”。", "For items without a receipt, check the original path and select Restore in Windows Recycle Bin.") :
      L("只有带还原凭据的项目可以在这里还原。还原不会覆盖同名文件。", "Restore is available for items with receipts. Existing files will not be overwritten.")));
  }
  if (!ui.rows.length) view.append(message("journal", L("暂无清理记录", "No activity yet"),
    L("执行过的操作和恢复提示会显示在这里。", "Actions and recovery instructions will appear here.")));
  more(view, ui.rows, 50, row => outcome(row, true));
  return view;
}

function disks() {
  const view = div("stack", div("row spread", elt("h2", "", L("可用卷", "Available volumes")),
    btn(L("刷新列表", "Refresh"), () => navigate("disks"))),
    hint(ui.demo ? L("演示中的卷均为模拟数据。", "These demo volumes use synthetic data.") :
      L("选择一个卷并确认后，才会扫描其中的项目和作品。", "Confirm a volume to scan for projects and media.")));
  if (!ui.disks.disks.length) view.append(hint(L("没有可用卷。", "No volumes found.")));
  for (const [disk, info] of ui.disks.disks.entries()) {
    const b = btn(icon("disks"), () => scan("inspect_volume", { epoch: ui.disks.epoch, disk }), "row card");
    b.append(text(info.path, "grow"), text(info.free == null ? "" : size(info.free) + L(" 可用", " free")), icon("next"));
    view.append(b);
  }
  return view;
}

function watchLabel() {
  if (readOnly()) return L("只读模式下已暂停监听。", "Watching is paused in read-only mode.");
  if (ui.stale) return L("等待重新扫描", "Awaiting rescan");
  if (ui.manual) return L("手动选择期间已暂停刷新", "Refresh paused for your selection");
  if (!ui.monitoring?.active) return L("定时重扫 · 每分钟", "Periodic rescan · Every minute");
  return ui.monitoring.limited ? L("部分目录监听中 · 每分钟复扫", "Partial watch · Rescan every minute") :
    L("监听文件变化 · 每分钟复扫", "Watching for changes · Rescan every minute");
}

function settings() {
  const view = div("stack", elt("h2", "", L("外观与语言", "Appearance & language")));
  function choice(name, values, selected, apply, disabled = false) {
    const buttons = div("row wrap");
    for (const [id, label] of values) {
      const b = btn(label, () => apply(id));
      b.disabled = disabled;
      b.setAttribute("aria-pressed", String(selected === id));
      buttons.append(b);
    }
    return div("row spread wrap", text(name), buttons);
  }
  view.append(choice(L("外观", "Appearance"), [["system", L("跟随系统", "System")], ["light", L("浅色", "Light")],
    ["dark", L("深色", "Dark")]], ui.theme, setTheme),
    choice(L("语言", "Language"), [[true, "简体中文"], [false, "English"]], ui.zh, value => {
      if (ui.zh !== value) toggleLanguage();
    }));
  if (ui.demo) {
    view.append(hint(L("演示使用合成数据。退出后需重新选择目录。", "The demo uses synthetic data. Choose a folder after leaving.")));
    return view;
  }
  view.append(elt("h2", "", L("扫描", "Scanning")),
    choice(L("项目休眠天数", "Idle days for projects"), [7, 30, 60, 90].map(n => [n, n]), ui.days, setDays),
    choice(L("监听并刷新", "Watch for changes"), [[false, L("关闭", "Off")], [true, L("开启", "On")]], ui.auto, setAuto, readOnly()),
    hint(L("概览空闲时，文件夹有变化自动重扫，每分钟复扫。手动选择、预演和整卷模式暂停自动重扫。更改语言或天数会刷新报告。",
      "Idle Overview refreshes on changes and every minute. Manual picks, previews and whole-volume scans pause auto-refresh. Language or idle-day changes refresh the report.")));
  if (ui.auto && ui.data && !ui.data.external) view.append(hint(watchLabel()));
  view.append(div("row spread", div("grow", elt("strong", "", L("最近扫描", "Recent folders")),
    hint(L("仅清除最近目录列表。日志与报告仍保留在本机。", "Clearing the list preserves local reports and journals."))),
    btn(L("清空列表", "Clear list"), clearRecent)));
  if (ui.version) {
    view.append(div("row spread", elt("h2", "", L("离线更新检查", "Offline update check")),
      text("SuckMyDisk · " + ui.version.version, "muted")));
    if (ui.version.trusted) {
      view.append(hint(L("选择包含清单、签名、校验和及安装包的本地目录。验签通过后可暂存到新目录，不会自动安装。",
        "Choose a local folder with the manifest, signature, checksums and archive. Verified releases can be staged in a new folder without installation.")),
        btn(L("选择发布目录并验签", "Choose release folder and verify"), verifyUpdate));
    } else {
      view.append(hint(L("当前版本未内置受信发布公钥，无法验证离线更新。",
        "This build has no trusted release key. Offline verification is unavailable.")));
    }
  }
  return view;
}
