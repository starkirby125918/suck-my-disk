"use strict";

const labels = {
  en: {
    language: "中文", dark: "Switch to dark mode", light: "Switch to light mode",
    readOnly: "Read only", choose: "Choose folder", rescan: "Rescan",
    title: "Folder scan", choosing: "Choosing a folder…", scanning: "Scanning folder…",
    unselected: "No folder selected", welcome: "How much space does a folder use?",
    guide: "Choose a folder to compare file sizes with space on disk. Your files stay untouched.",
    failed: "Couldn’t scan the folder", retry: "Check folder access and rescan, or choose another folder.",
    unavailable: "Open this page in the SuckMyDisk desktop app.",
    invalid: "The scan returned an incomplete or invalid response.",
    usage: "Storage usage", complete: "Scan complete", exclusions: "Completed with skips", empty: "Empty folder", partial: "Partial results",
    allocated: "Allocated on disk", logical: "Logical size", byte: "byte", bytes: "bytes",
    files: "File names", unique_files: "Unique files", directories: "Subfolders",
    skipped: "Skipped", errors: "Errors",
    warning: "Some entries were skipped or couldn’t be read. Totals may be incomplete.",
    note: "Known disk allocations count hard links once. Logical size counts each file name. Both bars use the larger size as their scale.",
  },
  zh: {
    language: "English", dark: "切换至深色模式", light: "切换至浅色模式",
    readOnly: "只读", choose: "选择文件夹", rescan: "重新扫描",
    title: "文件夹扫描", choosing: "正在选择文件夹…", scanning: "正在扫描文件夹…",
    unselected: "尚未选择文件夹", welcome: "看看文件夹占了多少空间",
    guide: "选择一个文件夹，对比文件大小与实际分配的磁盘空间。扫描全程只读，文件保持原样。",
    failed: "无法扫描文件夹", retry: "请检查访问权限后重新扫描，或选择其他文件夹。",
    unavailable: "请在 SuckMyDisk 桌面应用中打开此页面。",
    invalid: "扫描返回的数据不完整或格式有误。",
    usage: "空间占用", complete: "扫描完成", exclusions: "已完成，有跳过项", empty: "空文件夹", partial: "部分结果",
    allocated: "已分配磁盘空间", logical: "逻辑大小", byte: "字节", bytes: "字节",
    files: "文件名数", unique_files: "去重后文件数", directories: "子文件夹",
    skipped: "已跳过", errors: "错误",
    warning: "部分项目已跳过或无法读取，统计结果可能不完整。",
    note: "已分配空间按已知数据统计，硬链接只计一次。逻辑大小按文件名分别计入。两条横条以较大值为满格。",
  },
};

const byId = id => document.getElementById(id);
const systemDark = window.matchMedia("(prefers-color-scheme: dark)");
let language = navigator.language.startsWith("zh") ? "zh" : "en";
let themeOverride;
let result;
let failure;
let busy;

function applyTheme() {
  const dark = themeOverride ?? systemDark.matches;
  document.documentElement.classList.toggle("dark", dark);
  byId("moon").toggleAttribute("hidden", dark);
  byId("sun").toggleAttribute("hidden", !dark);
  const hint = labels[language][dark ? "light" : "dark"];
  byId("theme").title = hint;
  byId("theme").setAttribute("aria-label", hint);
}

const counts = ["files", "unique_files", "directories", "skipped", "errors"];

// The desktop bridge sends decimal strings, even for counts. Never round-trip through Number.
function decode({ root, summary }) {
  if (typeof root !== "string" || !root) throw new Error();
  const values = {};
  for (const key of [...counts, "allocated_bytes", "logical_bytes"]) {
    const value = summary[key];
    if (typeof value !== "string" || !/^\d+$/.test(value)) throw new Error();
    values[key] = BigInt(value);
  }
  return { root, ...values, timestamp: new Date() };
}

function showSize(id, bytes, maximum) {
  const units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
  let scale = 1n, unit = 0;
  while (unit < units.length - 1 && bytes >= scale * 1000n) {
    scale *= 1000n;
    unit++;
  }
  const hundredths = (bytes * 100n + scale / 2n) / scale;
  const whole = (hundredths / 100n).toLocaleString(language);
  const fraction = String(hundredths % 100n).padStart(2, "0");
  byId(id).textContent = unit ? `${whole}.${fraction}` : whole;
  byId(id + "-unit").textContent = units[unit];
  const suffix = bytes === 1n ? labels[language].byte : labels[language].bytes;
  byId(id + "-exact").textContent = `${bytes.toLocaleString(language)} ${suffix}`;
  byId(id + "-bar").value = maximum ? Number(bytes * 10000n / maximum) : 0;
}

function render() {
  const t = labels[language];
  const showResults = !busy && !failure && result;
  const welcome = !busy && !failure && !result;
  byId("welcome").hidden = !welcome;
  byId("choose").hidden = welcome;
  byId("choose").disabled = byId("start").disabled = Boolean(busy);
  byId("rescan").disabled = welcome || Boolean(busy);
  byId("rescan").classList.toggle("primary", !welcome);
  byId("pending").hidden = !busy;
  byId("failure").hidden = Boolean(busy) || !failure;
  byId("results").hidden = byId("note").hidden = !showResults;
  byId("activity").textContent = busy === "choose_folder" ? t.choosing : t.scanning;
  byId("reason").textContent = failure?.message ?? t[failure?.key] ?? "";

  // This string is for display only. Never send it back to the backend as a path.
  const path = result?.root ?? "";
  const separator = path.startsWith("/") ? "/" : "\\";
  byId("name").textContent = path.split(separator).pop() || path || t.title;
  byId("root").textContent = byId("root").title = welcome ? t.unselected : path;
  if (!showResults) return;

  const partial = result.skipped > 0n || result.errors > 0n;
  const empty = !result.files && !result.directories;
  byId("status").textContent = result.errors ? t.partial : result.skipped ? t.exclusions : empty ? t.empty : t.complete;
  byId("status").classList.toggle("partial", partial);
  byId("warning").hidden = !partial;
  byId("finished").dateTime = result.timestamp.toISOString();
  byId("finished").textContent = result.timestamp.toLocaleTimeString(language);
  byId("finished").title = result.timestamp.toLocaleString(language);

  const { allocated_bytes: allocated, logical_bytes: logical } = result;
  const maximum = allocated > logical ? allocated : logical;
  showSize("allocated", allocated, maximum);
  showSize("logical", logical, maximum);
  for (const key of counts) {
    byId(key).textContent = result[key].toLocaleString(language);
    byId(key).classList.toggle("partial", result[key] > 0n);
  }
}

async function scan(command) {
  if (busy) return;
  busy = command;
  render();
  try {
    const invoke = window.__TAURI__?.core?.invoke;
    if (!invoke) {
      failure = { key: "unavailable" };
      return;
    }
    const response = await invoke(command);
    if (response === null) {
      // Cancelling the picker leaves the selection unchanged. A null scan means no root.
      if (command === "scan") {
        result = undefined;
        failure = undefined;
      }
      return;
    }
    try {
      result = decode(response);
      failure = undefined;
    } catch {
      result = undefined;
      failure = { key: "invalid" };
    }
  } catch (error) {
    result = undefined;
    failure = { message: String(error) };
  } finally {
    busy = undefined;
    render();
  }
}

function translate() {
  document.documentElement.lang = language === "zh" ? "zh-CN" : "en";
  for (const node of document.querySelectorAll("[data-i18n]")) {
    node.textContent = labels[language][node.dataset.i18n];
  }
  byId("language").lang = language === "zh" ? "en" : "zh-CN";
  applyTheme();
}

byId("theme").onclick = () => {
  themeOverride = !(themeOverride ?? systemDark.matches);
  applyTheme();
};
systemDark.addEventListener("change", applyTheme);
byId("language").onclick = () => {
  language = language === "zh" ? "en" : "zh";
  translate();
  render();
};
byId("start").onclick = byId("choose").onclick = () => scan("choose_folder");
byId("rescan").onclick = () => scan("scan");
document.addEventListener("keydown", event => {
  if (event.key === "F5" || (event.ctrlKey && event.key.toLowerCase() === "r")) {
    event.preventDefault();
    if (!event.repeat && !byId("rescan").disabled) scan("scan");
  }
});

translate();
scan("scan");
