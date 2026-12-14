"use strict";

// The native scheduler decides when to check. A heartbeat can never authorize
// an install, and a result from before a mode or preference change is obsolete.
let pollingUpdates = false;
let updateGeneration = 0;
function resetUpdates() {
  ++updateGeneration;
  ui.version = null;
}

function receiveUpdate(info) {
  if (!info || ui.demo) return;
  if (info.staged) {
    const close = () => modal.close();
    showModal(L("已暂存", "Staged") + " · " + info.version,
      div("modal-body", pathText(info.staged), hint(L("便携版已解包，尚未安装或启动。", "Portable files extracted. No installation or launch."))),
      [btn(L("完成", "Done"), close, "primary")], close);
    return;
  }
  if (info.exit) {
    showModal(L("正在退出", "Closing SuckMyDisk"), hint(info.pending ?
      L("已将更新交给安装器。安装完成后请重新打开应用。", "The installer has taken over. Reopen the app when installation finishes.") :
      L("已完成安装。请重新打开应用。", "Installation complete. Open the app again.")), []);
    return;
  }
  if (JSON.stringify(info) === JSON.stringify(ui.version)) return;
  ui.version = info;
  if (!ui.busy && !modal.open) {
    renderFrame();
    renderSelection();
    if (ui.page === "settings") renderContent();
  }
}

async function updateTick() {
  if (pollingUpdates || ui.busy || ui.poll || modal.open || ui.demo || readOnly() ||
      ui.version?.trusted === false || ui.version?.online?.local || !window.__TAURI__?.core?.invoke) return;
  const generation = updateGeneration;
  pollingUpdates = true;
  try {
    const status = await invoke("online_update", { request: { action: "tick" }, zh: ui.zh });
    if (generation === updateGeneration && !readOnly()) receiveUpdate(status);
  } catch {
    // The native scheduler retains failures and its retry time. Never cover a
    // scan or a confirmation with a background notification.
  } finally {
    pollingUpdates = false;
  }
}
setInterval(updateTick, 30000);

async function updateRequest(request) {
  const info = ui.version;
  if (ui.demo || readOnly() || !info?.trusted || !info.online || ui.busy || modal.open) return;
  const { action } = request;
  const label = ({
    check: L("正在检查更新", "Checking for updates"),
    mirror: L("选择并验证本地更新目录", "Choose and verify a local update folder"),
    stageMirror: L("验证并暂存", "Verify and stage"),
    download: info.online.local ? L("正在核验本地文件", "Verifying local files") : L("正在下载并验签", "Downloading and verifying"),
    install: L("正在核对安装请求", "Reviewing installation"),
  })[action] || L("正在更新偏好设置", "Updating preferences");
  ++updateGeneration;
  await task(label, () => invoke("online_update", { request, zh: ui.zh }), {
    stop: action === "check" || action === "download",
    after: receiveUpdate,
  });
  // Restore the native value after the user cancels a permission prompt or
  // a settings write fails. The browser never owns installation permission.
  if (ui.page === "settings" && !modal.open) renderContent();
}

function updateSettings(info) {
  const u = info.online;
  const p = u?.preferences;
  const disabled = !info.trusted || !p || readOnly();
  const method = u?.offer?.method;
  const managed = Boolean(u?.offer) && !["windows-installer", "portable"].includes(method);
  const section = div("update-panel");
  const check = btn(L("检查更新", "Check for updates"), () => updateRequest({ action: "check" }));
  check.disabled = disabled || u?.local;
  section.append(div("row wrap spread",
    div("grow", elt("h2", "", L("软件更新", "Software updates")), hint("SuckMyDisk · " + info.version)),
    check));
  if (!info.trusted) {
    section.append(hint(L("当前构建未内置受信发布公钥。在线更新和离线验签均已停用。",
      "This build has no trusted release key. Online updates and offline verification are disabled.")));
  } else if (readOnly()) {
    section.append(hint(L("报告只读，已暂停在线更新。请先重新扫描。", "Online updates are paused for this read-only report. Rescan first.")));
  } else if (info.settingsError) {
    section.append(div("warning", text(info.settingsError)));
  } else if (p) {
    const status = div("update-status");
    status.setAttribute("role", "status");
    if (u.local) {
      status.append(hint(L("已选择本地镜像。暂停联网检查，退出时不会自动安装。", "Local mirror selected. Online checks and installation on exit are paused.")),
        btn(L("退出本地镜像", "Leave local mirror"), () => updateRequest({ action: "leaveMirror" })));
    } else if (p.lastCheck) status.append(hint(L("上次检查 · ", "Last checked · ") + stamp(p.lastCheck * 1000)));
    if (u.error) {
      status.append(div("warn", text(u.error)));
      if (!u.local && p.autoCheck && p.nextCheck) status.append(hint(L("下次自动检查 · ", "Next automatic check · ") + stamp(p.nextCheck * 1000)));
    }
    if (u.offer) {
      const offer = u.offer;
      const title = u.ready ? L("已验签，可安装", "Verified and ready") : L("有新版本", "Update available");
      status.append(div("row wrap", elt("strong", "", title + " · " + offer.version),
        text(size(offer.bytes), "muted")));
      if (offer.notes) {
        const notes = elt("details", "release-notes", elt("summary", "", L("更新说明", "Release notes")),
          elt("p", "", offer.notes));
        notes.open = true;
        status.append(notes);
      }
      if (method === "apt") {
        status.append(hint(L("此版本由 APT 管理。仅在已配置可信软件源时，使用系统更新工具升级已安装的 SuckMyDisk 组件。",
          "APT manages this installation. Use your system updater only after configuring a trusted repository.")));
      } else if (method === "windows-portable" && !u.local) {
        status.append(hint(L("Windows 便携版请在当前用户的普通终端中验签并解包至新目录，再手动切换版本。",
          "For the portable Windows build, verify and extract the update in a standard user terminal, then switch folders manually.")),
          pathText(L("smd update --stage <新目录>", "smd update --stage <new-directory>")));
      } else if (managed) {
        status.append(hint(L("当前安装方式不支持应用内升级。", "In-app installation is unavailable for this build.")));
      } else {
        if (offer.syncCli) status.append(hint(L("包含已安装的命令行工具。", "Includes the installed command-line tool.")));
        const action = u.ready ? "install" : "download";
        const label = u.ready ? L("安装并退出", "Install and exit") :
          u.local ? L("核验本地文件", "Verify local files") : L("下载并验签", "Download and verify");
        status.append(btn(label, () => updateRequest({ action, ticket: u.ticket }), "primary"));
      }
      if (u.local) status.append(btn(L("暂存便携版", "Stage portable files"),
        () => updateRequest({ action: "stageMirror", ticket: u.ticket })));
    } else if (u.checked && !u.error) {
      status.append(text(L("已是此通道的最新版本。", "Up to date on this channel."), "safe"));
    }
    if (status.children.length) section.append(status);
    if (u.local) {
      section.append(btn(L("选择其他本地镜像", "Choose another mirror"), () => updateRequest({ action: "mirror" })));
      return section;
    }
    const channels = div("row");
    for (const [channel, label] of [["stable", L("稳定版", "Stable")], ["beta", L("Beta 测试版", "Beta")]]) {
      const option = btn(label, () => updateRequest({ action: "setChannel", channel }));
      option.setAttribute("aria-pressed", String(p.channel === channel));
      channels.append(option);
    }
    section.append(div("row spread wrap", text(L("更新通道", "Update channel")), channels));
    if (!u.offer) section.append(hint(L(
      "应用内安装仅适用于已注册的 Windows 安装版和当前用户拥有且可写的 Linux 便携版。",
      "In-app installation requires a registered Windows installation or a writable Linux portable copy owned by you.")));
    function preference(label, action, enabled, description, inactive = false) {
      const box = elt("input");
      box.type = "checkbox";
      box.checked = enabled;
      box.disabled = inactive;
      box.setAttribute("aria-label", label);
      box.onchange = () => {
        const value = box.checked;
        box.checked = enabled;
        if (!box.disabled) return updateRequest({ action, enabled: value });
      };
      section.append(elt("label", "row update-setting", box, div("grow", text(label), description ? hint(description) : null)));
    }
    preference(L("自动检查更新", "Check automatically"), "setAutomatic", p.autoCheck,
      L("应用空闲时每天向 GitHub 检查一次。网络失败后约 1 小时重试。",
        "Check GitHub daily while idle. Retry after about an hour on failure."));
    if (!managed) {
      preference(L("自动下载更新", "Download automatically"), "setDownload", p.autoDownload,
        L("只保留本次运行中已通过签名校验的更新。", "Verified downloads are kept for this session only."), !p.autoCheck);
      if (info.windows) preference(L("同步更新已安装的 CLI", "Also update installed CLI"), "setSyncCli", p.syncCli);
      preference(L("本次退出时安装", "Install on exit this session"), "setExit", u.onExit,
        L("需要系统对话框确认。更改通道或更新偏好会撤销本次授权。", "Requires native confirmation. Changing update preferences revokes consent."),
        !p.autoDownload || !p.autoCheck);
    }
  }
  if (info.trusted) {
    section.append(elt("strong", "", L("离线更新检查", "Offline update check")));
    if (!disabled) section.append(hint(L("从含有 smd-update.json、签名与安装包的目录更新，不访问网络。",
      "Use a local folder with smd-update.json, its signature and packages. No network access is required.")),
      btn(L("选择本地签名镜像", "Choose signed local mirror"), () => updateRequest({ action: "mirror" })));
    section.append(hint(L("旧版 release.json 目录仅支持验签与暂存。无需安装或启动。",
        "Legacy release.json folders support verification and staging only. No installation or launch.")),
      btn(L("选择发布目录并验签", "Choose release folder and verify"), verifyUpdate));
  }
  return section;
}
