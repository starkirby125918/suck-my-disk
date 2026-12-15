use serde::Serialize;
use serde_json::{Value, json};
use smd_core::Index;
use smd_engine::{Options, Preview, Snapshot};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, ipc::Channel};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

mod monitor;
mod program;
mod tray;
mod updates;
mod workflow;

type Reply = Result<Value, String>;

// Keep the executor's ID out of the WebView. Rejecting the native dialog,
// replacing a scan and closing the window all release this single plan.
struct Pending {
    root: PathBuf,
    ticket: String,
    plan: Preview,
}

impl Pending {
    fn discard(&mut self) -> Result<(), String> {
        if !self.plan.plan_id.is_empty() {
            smd_engine::discard(&self.root, &self.plan.plan_id)?;
            self.plan.plan_id.clear();
        }
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = self.discard();
    }
}

#[derive(Default)]
struct Session {
    root: Option<PathBuf>,
    external: bool,
    demo: bool,
    snapshot: Option<Arc<Snapshot>>,
    // Unsaved scans can serve the space map, but never expose a Snapshot
    // to preview, confirmation, program exit, monitoring or event refresh.
    read_only_index: Option<Index>,
    current: Option<Pending>,
    previews: u64,
    epoch: u64,
    disks: Vec<PathBuf>,
    disk_epoch: u64,
    zh: bool,
    monitor: monitor::Monitor,
    recent: Vec<PathBuf>,
    recent_epoch: u64,
    remember: bool,
    release: Option<workflow::Release>,
    release_epoch: u64,
    updater: updates::Updater,
    journal: Option<workflow::Journal>,
    journal_epoch: u64,
}

impl Session {
    fn clear(&mut self) {
        self.updater.interrupt();
        self.monitor = monitor::Monitor::default();
        self.current = None;
        self.release = None;
        self.journal = None;
        self.snapshot = None;
        self.read_only_index = None;
        self.disks.clear();
        self.recent.clear();
        self.epoch += 1;
    }

    fn require_fresh(&self) -> Result<(), String> {
        if self.read_only_index.is_some() {
            return Err("Read-only report. Rescan first. / 报告只读，请重新扫描。".into());
        }
        if self.monitor.changed() {
            return Err(
                "Files changed. Rescan before cleanup. / 文件已变化，清理前请重新扫描。".into(),
            );
        }
        Ok(())
    }

    fn live(&self) -> Result<(), String> {
        if self.demo {
            return Err("Disabled in demo / 演示模式已禁用".into());
        }
        Ok(())
    }

    fn snapshot(&self, epoch: u64) -> Result<&Snapshot, String> {
        self.live()?;
        self.snapshot
            .as_deref()
            .filter(|_| epoch == self.epoch)
            .ok_or_else(|| "Please scan again / 请重新扫描".into())
    }

    fn display_index(&self, epoch: u64) -> Result<&Index, String> {
        self.live()?;
        self.snapshot
            .as_ref()
            .map(|s| &s.index)
            .or(self.read_only_index.as_ref())
            .filter(|_| epoch == self.epoch)
            .ok_or_else(|| "Please scan again / 请重新扫描".into())
    }

    fn monitor_status(&mut self, epoch: u64, enabled: Option<bool>) -> Reply {
        let snapshot = self.snapshot(epoch)?;
        if let Some(start) = enabled {
            self.monitor = if start {
                monitor::Monitor::for_index(&snapshot.index)
            } else {
                monitor::Monitor::default()
            };
        }
        Ok(self.monitor.status())
    }

    fn discard(&mut self) -> Result<(), String> {
        if let Some(mut pending) = self.current.take() {
            pending.discard()?;
        }
        Ok(())
    }

    fn review(&mut self, epoch: u64, ids: &[String], cancel: &AtomicBool) -> Reply {
        self.updater.interrupt();
        self.discard()?;
        self.require_fresh()?;
        if ids.is_empty() {
            return Err("Nothing selected / 未选中清理项".into());
        }
        self.previews += 1;
        let snapshot = self.snapshot(epoch)?;
        let pending = Pending {
            root: snapshot.index.root.clone(),
            ticket: format!("gui-{}-{}", snapshot.generation, self.previews),
            plan: smd_engine::preview(snapshot, ids)?,
        };
        check_cancel(cancel)?;
        self.require_fresh()?;
        let mut result = wire(&pending.plan)?;
        result["planId"] = json!(pending.ticket);
        self.current = Some(pending);
        Ok(result)
    }

    fn take_plan(&mut self, id: &str) -> Result<Pending, String> {
        self.live()?;
        self.current
            .take()
            .filter(|pending| self.read_only_index.is_none() && pending.ticket == id)
            .ok_or_else(|| "Preview again / 请重新预演".into())
    }

    fn refresh(
        &mut self,
        zh: bool,
        days: u32,
        cancel: &AtomicBool,
        channel: Option<Channel<Value>>,
    ) -> Reply {
        if self.demo {
            return Ok(json!({"demo": true}));
        }
        if !(1..=3650).contains(&days) {
            return Err("Expected 1–3650 days / 休眠天数应为 1–3650".into());
        }
        self.clear();
        self.zh = zh;
        let Some(root) = &self.root else {
            return Ok(Value::Null);
        };
        let options = Options {
            zh,
            days,
            external: self.external,
            ..Default::default()
        };
        let progress = workflow::progress(channel);
        let (snapshot, save_error) =
            smd_engine::inspect_for_display(root, &options, cancel, &progress)?;
        check_cancel(cancel)?;
        let remember = save_error.is_none() && std::mem::take(&mut self.remember);
        let failed =
            remember && !self.external && smd_engine::remember_root(&snapshot.index.root).is_err();
        let mut response = self.publish(snapshot, save_error)?;
        response["recentError"] = json!(failed);
        Ok(response)
    }

    fn publish(&mut self, snapshot: Snapshot, save_error: Option<String>) -> Reply {
        self.root = Some(snapshot.index.root.clone());
        let response = json!({
            "epoch": self.epoch,
            "root": snapshot.index.root.to_string_lossy(),
            "summary": wire(&snapshot.index.summary)?,
            "report": wire(&snapshot.report)?,
            "saveError": save_error,
            "external": self.external,
            "windows": cfg!(windows),
        });
        if save_error.is_some() {
            self.updater.reset();
            self.read_only_index = Some(snapshot.index);
        } else {
            self.snapshot = Some(Arc::new(snapshot));
        }
        Ok(response)
    }

    fn refresh_events(&mut self, epoch: u64, zh: bool, days: u32, cancel: &AtomicBool) -> Reply {
        let prior = self.snapshot(epoch)?;
        if self.current.is_some() {
            return Err("Finish reviewing first / 请先完成预演".into());
        }
        let root = self.root.as_deref().ok_or("Missing root")?;
        if prior.options.zh != zh
            || prior.options.days != days
            || self.external
            || prior.options.external
            || std::path::absolute(root).ok().as_ref() != Some(&prior.index.root)
        {
            return self.refresh(zh, days, cancel, None);
        }
        // Keep the old watcher alive through publication. If the disk changes
        // during the handoff, invalidate the new snapshot and force a full scan.
        let watcher = std::mem::take(&mut self.monitor);
        let prior = self.snapshot.take().ok_or("Missing scan")?;
        let dirty = watcher.take(&prior.index);
        self.clear();
        let (next, save_error) = match dirty {
            Some(paths) => smd_engine::refresh_for_display(&prior, &paths, cancel)?,
            None => {
                smd_engine::inspect_for_display(&prior.index.root, &prior.options, cancel, &|_| {})?
            }
        };
        check_cancel(cancel)?;
        if save_error.is_none() {
            self.monitor = watcher.handoff(&next.index);
        }
        let mut value = self.publish(next, save_error)?;
        value["watch"] = self.monitor.status();
        Ok(value)
    }
}

struct Desktop {
    session: Mutex<Session>,
    started: std::time::Instant,
    // Cancellation must remain accessible while a worker owns the session.
    cancel: AtomicBool,
}

fn check_cancel(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::Relaxed) {
        return Err("Stopped / 已停止".into());
    }
    Ok(())
}

// All integer fields in engine reports cross the WebView boundary losslessly.
// The UI never passes the resulting presentation data back as executable actions.
fn wire(value: &impl Serialize) -> Reply {
    fn convert(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(convert),
            Value::Object(fields) => fields.values_mut().for_each(convert),
            Value::Number(n) => *value = Value::String(n.to_string()),
            _ => (),
        }
    }
    let mut output = serde_json::to_value(value).map_err(|e| e.to_string())?;
    convert(&mut output);
    Ok(output)
}

async fn worker(
    app: AppHandle,
    run: impl FnOnce(&mut Session, &AtomicBool, &AppHandle) -> Reply + Send + 'static,
) -> Reply {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Desktop>();
        let mut session = state.session.try_lock().map_err(|_| "Busy / 请稍后重试")?;
        if session.updater.exiting {
            return Err("Installing update / 正在安装更新".into());
        }
        state.cancel.store(false, Ordering::Relaxed);
        let before = session.epoch;
        let result = run(&mut session, &state.cancel, &app);
        if before != session.epoch
            && let Some(tray) = app.try_state::<tray::Tray>()
        {
            tray.update(
                session
                    .display_index(session.epoch)
                    .ok()
                    .map(|i| i.volume_free),
                session.zh,
            );
        }
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn cancel(state: tauri::State<'_, Desktop>) {
    state.cancel.store(true, Ordering::Relaxed);
}

#[tauri::command]
async fn set_demo(app: AppHandle, enabled: bool) -> Reply {
    worker(app, move |session, _, _| {
        session.clear();
        session.demo = enabled;
        session.updater.reset();
        session.root = None;
        session.remember = false;
        session.external = false;
        Ok(Value::Null)
    })
    .await
}

#[tauri::command]
async fn check_update(app: AppHandle, verify: bool) -> Reply {
    worker(app, move |s, _, app| {
        s.live()?;
        let trusted = option_env!("SMD_UPDATE_PUBLIC_KEY");
        if !verify {
            return s.updater.status(s.read_only_index.is_some());
        }
        if !smd_engine::update::configured() {
            return Err("No trusted release key configured / 未配置受信发布公钥".into());
        }
        s.release = None;
        let Some(folder) = app.dialog().file().blocking_pick_folder() else {
            return Ok(Value::Null);
        };
        let dir = folder.into_path().map_err(|e| e.to_string())?;
        let checked = smd_engine::update::check(&dir, trusted, true)?;
        let mut result = wire(&checked)?;
        s.release_epoch += 1;
        result["ticket"] = json!(s.release_epoch);
        s.release = Some(workflow::Release { dir, checked });
        Ok(result)
    })
    .await
}

#[tauri::command]
async fn monitor(app: AppHandle, epoch: u64, enabled: Option<bool>) -> Reply {
    worker(app, move |s, _, _| s.monitor_status(epoch, enabled)).await
}

#[tauri::command]
async fn refresh_events(app: AppHandle, epoch: u64, zh: bool, days: u32) -> Reply {
    worker(app, move |s, flag, _| {
        s.refresh_events(epoch, zh, days, flag)
    })
    .await
}

#[tauri::command]
async fn scan(app: AppHandle, zh: bool, days: u32, progress: Channel<Value>) -> Reply {
    worker(app, move |s, flag, _| {
        let result = s.refresh(zh, days, flag, Some(progress))?;
        if result.is_null() {
            s.welcome()
        } else {
            Ok(result)
        }
    })
    .await
}

#[tauri::command]
async fn choose_folder(app: AppHandle, zh: bool, days: u32, progress: Channel<Value>) -> Reply {
    worker(app, move |s, flag, app| {
        s.live()?;
        let Some(file) = app.dialog().file().blocking_pick_folder() else {
            return Ok(Value::Null);
        };
        s.root = Some(file.into_path().map_err(|e| e.to_string())?);
        s.external = false;
        s.remember = true;
        s.refresh(zh, days, flag, Some(progress))
    })
    .await
}

#[tauri::command]
async fn volumes(app: AppHandle) -> Reply {
    worker(app, |s, _, _| {
        s.live()?;
        s.disks = smd_platform::volumes();
        s.disk_epoch += 1;
        Ok(json!({
            "epoch": s.disk_epoch,
            "disks": s.disks.iter().map(|p| json!({
                "path": p.to_string_lossy(),
                "free": smd_platform::volume_free(p).ok().map(|n| n.to_string()),
            })).collect::<Vec<_>>(),
        }))
    })
    .await
}

#[tauri::command]
async fn inspect_volume(
    app: AppHandle,
    epoch: u64,
    disk: usize,
    zh: bool,
    days: u32,
    progress: Channel<Value>,
) -> Reply {
    worker(app, move |s, flag, app| {
        s.live()?;
        let path = s
            .disks
            .get(disk)
            .filter(|_| epoch == s.disk_epoch)
            .ok_or("Refresh disks / 请刷新磁盘列表")?;
        if !smd_platform::volumes().contains(path) {
            return Err("Disk disconnected / 磁盘已断开".into());
        }
        if !ask(
            app,
            zh,
            format!(
                "{}\n{}",
                if zh {
                    "扫描整个卷？"
                } else {
                    "Scan this entire volume?"
                },
                path.display()
            ),
        ) {
            return Ok(Value::Null);
        }
        s.root = Some(path.clone());
        s.external = true;
        s.remember = false;
        s.refresh(zh, days, flag, Some(progress))
    })
    .await
}

fn ask(app: &AppHandle, zh: bool, message: String) -> bool {
    let (ok, cancel) = if zh {
        ("继续", "取消")
    } else {
        ("Continue", "Cancel")
    };
    app.dialog()
        .message(message)
        .title("SuckMyDisk")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            ok.into(),
            cancel.into(),
        ))
        .blocking_show()
}

// Node numbers are one-based offsets scoped to this snapshot. Zero is the root.
fn page(index: &Index, node: usize, offset: usize) -> Reply {
    let entries = &index.entries;
    let parent: &Path = if node == 0 {
        &index.root
    } else {
        &entries
            .get(node - 1)
            .filter(|n| n.is_dir)
            .ok_or("Unknown folder / 无效文件夹")?
            .path
    };
    let mut children: Vec<_> = entries
        .iter()
        .enumerate()
        .skip(node)
        .take_while(|(_, n)| n.path.starts_with(parent))
        .filter(|(_, n)| n.path.parent() == Some(parent))
        .collect();
    children.sort_unstable_by_key(|&(i, n)| (std::cmp::Reverse(n.bytes), i));
    let rows: Vec<_> = children
        .iter()
        .skip(offset)
        .take(100)
        .map(|&(i, n)| {
            json!({
                "node": i + 1,
                "name": n.path.file_name().unwrap_or_default().to_string_lossy(),
                "path": n.path.to_str(),
                "bytes": n.bytes.to_string(), "logical": n.logical.to_string(),
                "isDir": n.is_dir, "incomplete": n.incomplete, "links": n.links.to_string(),
            })
        })
        .collect();
    Ok(json!({ "count": children.len(), "rows": rows }))
}

#[tauri::command]
async fn listing(app: AppHandle, epoch: u64, node: usize, offset: usize) -> Reply {
    worker(app, move |s, _, _| {
        page(s.display_index(epoch)?, node, offset)
    })
    .await
}

#[tauri::command]
async fn records(app: AppHandle, epoch: u64) -> Reply {
    worker(app, move |s, _, _| {
        let root = &s.snapshot(epoch)?.index.root;
        wire(&smd_engine::history(root)?)
    })
    .await
}

#[tauri::command]
async fn preview(app: AppHandle, epoch: u64, ids: Vec<String>) -> Reply {
    worker(app, move |s, flag, _| s.review(epoch, &ids, flag)).await
}

#[tauri::command]
async fn discard_preview(app: AppHandle) -> Reply {
    worker(app, |s, _, _| {
        s.discard()?;
        Ok(Value::Null)
    })
    .await
}

#[tauri::command]
async fn confirm(app: AppHandle, epoch: u64, plan_id: String, progress: Channel<Value>) -> Reply {
    worker(app, move |s, flag, app| {
        let pending = s.take_plan(&plan_id)?;
        let plan = &pending.plan;
        s.require_fresh()?;
        let root = s.snapshot(epoch)?.index.root.clone();
        if !ask(app, s.zh, workflow::confirmation(plan, &root, s.zh)) {
            return Ok(Value::Null);
        }
        check_cancel(flag)?;
        s.require_fresh()?;
        // Even a failed or interrupted run may have changed the disk.
        s.clear();
        let mut outcomes = smd_engine::execute(&root, &plan.plan_id, flag, |outcome| {
            // The journal alone can exchange a receipt for a scoped, short-lived index.
            let mut visible = outcome.clone();
            visible.recoveries.clear();
            if let Ok(row) = wire(&visible) {
                let _ = progress.send(row);
            }
        })?;
        for outcome in &mut outcomes {
            outcome.recoveries.clear();
        }
        wire(&outcomes)
    })
    .await
}

fn main() {
    let arg = std::env::args_os().nth(1);
    let demo = arg.as_deref() == Some(std::ffi::OsStr::new("--demo"));
    let session = Session {
        demo,
        remember: !demo && arg.is_some(),
        root: arg.filter(|_| !demo).map(PathBuf::from),
        ..Default::default()
    };
    tauri::Builder::default()
        .manage(Desktop {
            session: Mutex::new(session),
            started: std::time::Instant::now(),
            cancel: AtomicBool::new(false),
        })
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<Desktop>();
                if let Ok(mut s) = state.session.try_lock() {
                    if updates::close(&mut s, window.app_handle()) {
                        api.prevent_close();
                    } else {
                        s.clear();
                    }
                } else {
                    // Let the worker settle before its window and journal disappear.
                    state.cancel.store(true, Ordering::Relaxed);
                    api.prevent_close();
                }
            }
        })
        .setup(|app| {
            // Best-effort cleanup of old app-owned update caches never blocks launch.
            let _ = smd_engine::update::housekeeping();
            // Some Linux desktops provide no notification area. Keep the main
            // window accessible regardless of tray support.
            let _ = tray::Tray::install(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            scan,
            refresh_events,
            choose_folder,
            volumes,
            inspect_volume,
            listing,
            records,
            preview,
            discard_preview,
            confirm,
            cancel,
            set_demo,
            monitor,
            check_update,
            updates::online_update,
            workflow::stage_update,
            workflow::new_scan,
            workflow::clear_recent,
            workflow::scan_home,
            workflow::scan_recent,
            workflow::open_system,
            workflow::journal,
            workflow::restore_entry,
            program::request_close
        ])
        .run(tauri::generate_context!())
        .expect("start SuckMyDisk");
}

#[cfg(test)]
mod tests;
