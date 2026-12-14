//! The renderer supplies a choice or opaque ticket. The native session owns
//! the verified offer, bytes, schedule, and one-session install consent.
use super::{AppHandle, Desktop, Reply, Session, Value, check_cancel, json, worker};
use serde::Deserialize;
use smd_engine::update::{self, Channel, Offer, Ready};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::Manager;
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

mod preferences;
use preferences::Preferences;

const UNAVAILABLE: &str = "Updates unavailable / 更新暂不可用";
const STALE: &str = "Check for updates again / 请重新检查更新";

fn can_install(method: &str) -> bool {
    matches!(method, "windows-installer" | "portable")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Request {
    Tick {},
    Check {},
    Mirror {},
    LeaveMirror {},
    StageMirror { ticket: u64 },
    Download { ticket: u64 },
    Install { ticket: u64 },
    SetChannel { channel: Channel },
    SetAutomatic { enabled: bool },
    SetDownload { enabled: bool },
    SetSyncCli { enabled: bool },
    SetExit { enabled: bool },
}

enum Package {
    Available(Offer),
    Downloaded(Ready),
}

impl Package {
    fn offer(&self) -> &Offer {
        match self {
            Self::Available(offer) => offer,
            Self::Downloaded(ready) => &ready.offer,
        }
    }
}

#[derive(Default)]
pub(super) struct Updater {
    prefs: Option<Preferences>,
    // Never read this grant from a preference file or the WebView.
    exit_grant: bool,
    local: bool,
    ticket: u64,
    package: Option<Package>,
    error: Option<String>,
    checked: bool,
    background: Option<Arc<AtomicBool>>,
    pub exiting: bool,
}

impl Updater {
    fn ready(&self) -> bool {
        matches!(self.package, Some(Package::Downloaded(_)))
    }
    fn offer(&self) -> Option<&Offer> {
        self.package.as_ref().map(Package::offer)
    }
    fn expire(&mut self) {
        if self.offer().is_some_and(|o| o.expires <= now()) {
            self.package = None;
            self.error = Some(STALE.into());
            self.checked = false;
            if let Some(prefs) = self.prefs.as_mut() {
                prefs.next_check = 0;
            }
        }
    }

    pub fn interrupt(&mut self) {
        if let Some(cancel) = self.background.take() {
            cancel.store(true, Ordering::Release);
        }
    }
    pub fn reset(&mut self) {
        self.interrupt();
        *self = Self {
            ticket: self.ticket + 1,
            ..Self::default()
        };
    }

    // Local mirrors never inherit the online install grant. The local mode
    // also survives a rejected signature so no network fallback is implicit.
    fn mirror(&mut self, local: bool) {
        self.interrupt();
        self.package = None;
        self.ticket += 1;
        self.local = local;
        self.exit_grant = false;
        self.checked = false;
        self.error = None;
    }

    fn init(&mut self) -> Result<Preferences, String> {
        self.expire();
        if let Some(p) = self.prefs {
            return Ok(p);
        }
        let p = Preferences::load()?;
        self.prefs = Some(p);
        Ok(p)
    }

    pub fn status(&mut self, readonly: bool) -> Reply {
        let trusted = update::configured();
        let mut result = json!({
            "version":env!("CARGO_PKG_VERSION"),"trusted":trusted,"windows":cfg!(windows),
        });
        if !trusted || readonly {
            return Ok(result);
        }
        let p = match self.init() {
            Ok(p) => p,
            Err(e) => {
                result["settingsError"] = json!(e);
                return Ok(result);
            }
        };
        result["online"] = json!({
            "preferences":p,
            "local":self.local,
            "onExit":self.exit_grant,
            "ticket":self.ticket,
            "checked":self.checked,
            "error":self.error,
            "offer": self.offer().map(|o| json!({
                "version":o.version,"method":o.method,"notes":o.notes,"channel":o.channel,
                "bytes":o.bytes.to_string(),"syncCli":o.sync_cli,
            })),
            "ready":self.ready(),
        });
        Ok(result)
    }

    fn record(&mut self, mut p: Preferences, result: Result<Option<Package>, String>) {
        self.ticket += 1;
        self.package = None;
        p.record(now(), result.is_ok());
        self.checked = result.is_ok();
        self.error = None;
        match result {
            Ok(package) => self.package = package,
            Err(e) => self.error = Some(e),
        }
        if self
            .offer()
            .is_some_and(|offer| !can_install(&offer.method))
        {
            self.exit_grant = false;
        }
        self.prefs = Some(p);
        if let Err(e) = p.save() {
            self.exit_grant = false;
            self.error = Some(e);
        }
    }

    fn change(
        &mut self,
        p: Preferences,
        request: Request,
        consent: impl FnOnce() -> bool,
        save: impl FnOnce(Preferences) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.local {
            return Err(UNAVAILABLE.into());
        }
        let mut next = p;
        match request {
            Request::SetExit { enabled } => {
                if !enabled {
                    self.exit_grant = false;
                } else if !p.auto_check
                    || !p.auto_download
                    || self.offer().is_some_and(|o| !can_install(&o.method))
                {
                    return Err(UNAVAILABLE.into());
                } else {
                    self.exit_grant = consent();
                }
                return Ok(());
            }
            Request::SetChannel { channel } => next.channel = channel,
            Request::SetAutomatic { enabled } => {
                next.auto_check = enabled;
                next.auto_download &= enabled;
            }
            Request::SetDownload { enabled } if p.auto_check => next.auto_download = enabled,
            Request::SetSyncCli { enabled } if cfg!(windows) => next.sync_cli = enabled,
            _ => return Err(UNAVAILABLE.into()),
        }
        if next != p {
            // A failed preference write must not silently preserve authorization.
            self.exit_grant = false;
            next.next_check = 0;
            let changed_scope = next.channel != p.channel || next.sync_cli != p.sync_cli;
            if changed_scope {
                next.last_check = 0;
            }
            save(next)?;
            if changed_scope {
                self.checked = false;
                self.package = None;
                self.ticket += 1;
            }
            self.prefs = Some(next);
            self.error = None;
        }
        Ok(())
    }

    fn selected(&self, ticket: u64) -> Result<&Offer, String> {
        self.offer()
            .filter(|o| ticket == self.ticket && o.expires > now() && can_install(&o.method))
            .ok_or_else(|| STALE.into())
    }

    fn take_download(&mut self) -> Option<Ready> {
        self.exit_grant = false;
        if !self.ready() {
            return None;
        }
        let Some(Package::Downloaded(ready)) = self.package.take() else {
            return None;
        };
        self.checked = false;
        self.ticket += 1;
        Some(ready)
    }
}

fn check(p: Preferences, cancel: &AtomicBool) -> Result<Option<Package>, String> {
    let Some(offer) = update::discover(p.channel, true, p.sync_cli, cancel)? else {
        return Ok(None);
    };
    check_cancel(cancel)?;
    if !p.auto_download || !can_install(&offer.method) {
        return Ok(Some(Package::Available(offer)));
    }
    update::download(&offer, cancel)
        .map(Package::Downloaded)
        .map(Some)
}

impl Session {
    fn can_update(&self) -> bool {
        !self.demo
            && self.read_only_index.is_none()
            && self.current.is_none()
            && !self.updater.exiting
    }

    fn begin_tick(&mut self, uptime: u64) -> Option<(Preferences, Arc<AtomicBool>)> {
        if !self.can_update()
            || self.updater.local
            || uptime < 30
            || self.updater.background.is_some()
        {
            return None;
        }
        let p = self.updater.init().ok()?;
        if !p.due(now()) {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.updater.background = Some(cancel.clone());
        Some((p, cancel))
    }
}

// A timer is only a wake-up signal. Never monopolize the scan lock across
// a background network request. Recheck ownership before publishing a result.
fn tick(app: AppHandle) -> Reply {
    let desktop = app.state::<Desktop>();
    let (p, token) = {
        let Ok(mut s) = desktop.session.try_lock() else {
            return Ok(Value::Null);
        };
        if !s.can_update() {
            return Ok(Value::Null);
        }
        if !update::configured() {
            return s.updater.status(false);
        }
        let Some(job) = s.begin_tick(desktop.started.elapsed().as_secs()) else {
            return s.updater.status(false);
        };
        job
    };
    let result = check(p, &token);
    let mut s = desktop.session.lock().map_err(|_| UNAVAILABLE)?;
    if !s
        .updater
        .background
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, &token))
    {
        return Ok(Value::Null);
    }
    s.updater.background = None;
    if token.load(Ordering::Acquire) || !s.can_update() {
        return Ok(Value::Null);
    }
    s.updater.record(p, result);
    s.updater.status(false)
}

fn approved(result: MessageDialogResult, confirm: &str, cancel: &AtomicBool) -> bool {
    !cancel.load(Ordering::Acquire)
        && matches!(result, MessageDialogResult::Custom(label) if label == confirm)
}

fn confirm(
    app: &AppHandle,
    zh: bool,
    channel: Channel,
    sync: bool,
    version: Option<&str>,
    cancel: &AtomicBool,
) -> bool {
    let channel = match (channel, zh) {
        (Channel::Stable, true) => "稳定版",
        (Channel::Stable, false) => "Stable",
        (Channel::Beta, _) => "Beta",
    };
    let (yes, message) = match (version, zh) {
        (None, true) => (
            "允许本次安装",
            format!("仅在本次运行期间，允许退出时安装已验签的 {channel} 通道更新？"),
        ),
        (None, false) => (
            "Allow this session",
            format!("Allow verified {channel} updates to install on exit for this session only?"),
        ),
        (Some(v), true) => (
            "安装并退出",
            format!("安装已验签的 {channel} 版本 {v} 并退出？请重新打开应用以使用新版。"),
        ),
        (Some(v), false) => (
            "Install and exit",
            format!(
                "Install verified {channel} version {v} and exit? Open the app again to use the new version."
            ),
        ),
    };
    let extra = match (sync, zh) {
        (true, true) => "已安装的命令行工具也会一同更新。",
        (true, false) => "Also update the installed command-line tool.",
        _ => "",
    };
    let (no, stop) = if zh {
        ("保留当前版本", "取消")
    } else {
        ("Keep current version", "Cancel")
    };
    let response = app
        .dialog()
        .message(format!("{message}\n{extra}"))
        .title("SuckMyDisk")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            no.into(),
            yes.into(),
            stop.into(),
        ))
        .blocking_show_with_result();
    approved(response, yes, cancel)
}

fn manual(
    s: &mut Session,
    request: Request,
    zh: bool,
    cancel: &AtomicBool,
    app: &AppHandle,
) -> Reply {
    if !s.can_update() || !update::configured() {
        return Err(UNAVAILABLE.into());
    }
    let u = &mut s.updater;
    u.interrupt();
    let p = u.init()?;
    match request {
        Request::Tick {} => return Err(UNAVAILABLE.into()),
        Request::Check {} if !u.local => {
            let result = check(p, cancel);
            check_cancel(cancel)?;
            u.record(p, result);
        }
        Request::Mirror {} => {
            let title = if zh {
                "选择包含 smd-update.json 的本地目录"
            } else {
                "Choose a folder with smd-update.json"
            };
            if let Some(folder) = app.dialog().file().set_title(title).blocking_pick_folder() {
                s.release = None;
                u.mirror(true);
                let dir = folder.into_path().map_err(|e| e.to_string())?;
                match update::from_directory(&dir, p.channel, true) {
                    Ok(offer) => u.package = Some(Package::Available(offer)),
                    Err(e) => u.error = Some(e),
                }
            }
        }
        Request::LeaveMirror {} if u.local => u.mirror(false),
        Request::StageMirror { ticket } if u.local => {
            let o = u
                .offer()
                .filter(|o| u.ticket == ticket && o.expires > now())
                .ok_or(STALE)?;
            let title = if zh {
                "选择暂存位置的父目录"
            } else {
                "Choose a parent folder for staging"
            };
            if let Some(folder) = app.dialog().file().set_title(title).blocking_pick_folder() {
                let destination = folder
                    .into_path()
                    .map_err(|e| e.to_string())?
                    .join(format!("SuckMyDisk-{}", o.version));
                let message = if zh {
                    format!(
                        "将已验签的便携版解包到以下新目录？不会安装或启动。\n{}",
                        destination.display()
                    )
                } else {
                    format!(
                        "Extract the verified portable archive to this new folder? No installation or launch.\n{}",
                        destination.display()
                    )
                };
                if super::ask(app, zh, message) {
                    let dir = update::stage_portable(o, &destination, cancel)?;
                    return Ok(json!({"staged":dir.to_string_lossy(),"version":o.version}));
                }
            }
        }
        Request::Download { ticket } => {
            if u.ready() {
                return Err(STALE.into());
            }
            let result = update::download(u.selected(ticket)?, cancel);
            check_cancel(cancel)?;
            match result {
                Ok(ready) => {
                    u.package = Some(Package::Downloaded(ready));
                    u.ticket += 1;
                    u.error = None;
                }
                Err(e) => u.error = Some(e),
            }
        }
        Request::Install { ticket } => {
            let o = u.selected(ticket)?;
            if !u.ready() {
                return Err(STALE.into());
            }
            if confirm(app, zh, o.channel, o.sync_cli, Some(&o.version), cancel) {
                u.selected(ticket)?;
                let ready = u.take_download().ok_or(STALE)?;
                match update::install(&ready, cancel) {
                    Ok(done) => {
                        u.exiting = true;
                        return Ok(
                            json!({"exit":true,"version":done.version,"pending":done.pending}),
                        );
                    }
                    Err(e) => u.error = Some(e),
                }
            } else {
                // A declined explicit install must not be retried when the
                // user immediately closes the window.
                u.exit_grant = false;
            }
        }
        _ => u.change(
            p,
            request,
            || confirm(app, zh, p.channel, p.sync_cli, None, cancel),
            Preferences::save,
        )?,
    }
    u.status(false)
}

#[tauri::command]
pub(super) async fn online_update(app: AppHandle, request: Request, zh: bool) -> Reply {
    if matches!(request, Request::Tick {}) {
        return tauri::async_runtime::spawn_blocking(move || tick(app))
            .await
            .map_err(|e| e.to_string())?;
    }
    let reply = worker(app.clone(), move |s, cancel, handle| {
        manual(s, request, zh, cancel, handle)
    })
    .await?;
    if reply["exit"] == true {
        app.exit(0);
    }
    Ok(reply)
}

// Only an actual OS close event can consume the native session grant.
// Preserve the window if the handoff fails, and never retry it on the next close.
pub(super) fn close(s: &mut Session, app: &AppHandle) -> bool {
    s.updater.interrupt();
    if s.updater.exiting {
        return true;
    }
    if !s.can_update() || s.updater.local || !s.updater.exit_grant || !update::configured() {
        return false;
    }
    s.updater.expire();
    let Some(ready) = s.updater.take_download() else {
        return false;
    };
    s.updater.exiting = true;
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match update::install(&ready, &AtomicBool::new(false)) {
            Ok(_) => app.exit(0),
            Err(error) => {
                if let Ok(mut s) = app.state::<Desktop>().session.lock() {
                    s.updater.error = Some(error.clone());
                    s.updater.exiting = false;
                }
                app.dialog()
                    .message(error)
                    .title("SuckMyDisk")
                    .kind(MessageDialogKind::Error)
                    .blocking_show();
            }
        }
    });
    true
}

#[cfg(test)]
mod tests;
