//! Desktop actions with native pickers, local handles and single-use confirmation.
use super::{AppHandle, Channel, Reply, Session, Value, ask, check_cancel, json, wire, worker};
use serde::Deserialize;
use smd_core::Summary;
use smd_engine::update::CheckedUpdate;
use smd_engine::{Action, Outcome, Preview};
use std::path::{Path, PathBuf};
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

pub(super) struct Release {
    pub dir: PathBuf,
    pub checked: CheckedUpdate,
}

pub(super) struct Journal {
    root: PathBuf,
    ids: Vec<String>,
}

fn irreversible(action: &Action) -> bool {
    match action {
        Action::Command { .. } | Action::Erase { .. } => true,
        Action::Compound { actions } => actions.iter().any(irreversible),
        Action::Delete { .. } | Action::DeleteAll { .. } | Action::Trash { .. } | Action::None => {
            false
        }
    }
}

/// Include the trusted action details even if the WebView has been modified.
pub(super) fn confirmation(plan: &Preview, root: &Path, zh: bool) -> String {
    let count = plan.items.len();
    let explicit = plan
        .items
        .iter()
        .filter(|item| irreversible(&item.action))
        .count();
    let prompt = if zh {
        format!("确认执行预演中的 {count} 项？")
    } else {
        format!("Run the {count} reviewed actions?")
    };
    let warning = match (explicit, zh) {
        (0, true) => "这些项目会移入回收站，暂时不会释放空间。".to_owned(),
        (0, false) => {
            "These items will go to the Trash. Space will not be freed immediately.".to_owned()
        }
        (_, true) => format!("其中 {explicit} 项包含工具命令或记录清除，可能永久移除数据。"),
        (_, false) => format!(
            "Tool cleanup or record erasure in {explicit} of these actions may permanently remove data."
        ),
    };
    let mut lines = vec![prompt, root.to_string_lossy().into_owned(), warning];
    let limit = 5;
    let mut items = plan.items.iter().collect::<Vec<_>>();
    items.sort_by_key(|item| !irreversible(&item.action));
    for item in items.into_iter().take(limit) {
        let title = item
            .label
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(90)
            .collect::<String>();
        lines.push(format!("• {title}"));
    }
    if count > limit {
        let more = count - limit;
        lines.push(if zh {
            format!("另有 {more} 项")
        } else {
            format!("Plus {more} more")
        });
    }
    lines.join("\n")
}

// The collector throttles updates and always publishes its final counters.
pub(super) fn progress(channel: Option<Channel<Value>>) -> impl Fn(&Summary) {
    move |summary| {
        let Some(channel) = &channel else { return };
        if let Ok(value) = wire(summary) {
            let _ = channel.send(value);
        }
    }
}

impl Session {
    pub(super) fn welcome(&mut self) -> Reply {
        self.live()?;
        self.recent_epoch += 1;
        let result = smd_engine::recent_roots();
        let available = result.is_ok();
        self.recent = result
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                p.is_absolute() && p.to_str().is_some_and(|s| !s.chars().any(char::is_control))
            })
            .take(8)
            .collect();
        Ok(json!({
            "welcome": true, "windows": cfg!(windows),
            "epoch": self.recent_epoch, "roots": self.recent, "available": available
        }))
    }

    pub(super) fn recent_at(&self, epoch: u64, index: usize) -> Result<PathBuf, String> {
        self.live()?;
        let path = self
            .recent
            .get(index)
            .filter(|_| self.recent_epoch == epoch)
            .ok_or("Refresh recent folders / 请刷新最近扫描列表")?;
        // The other process may have removed this entry, or a different
        // disk may now be mounted under the same display path.
        smd_engine::verify_recent_root(path)?;
        Ok(path.clone())
    }

    pub(super) fn journal_rows(&mut self, root: PathBuf) -> Reply {
        self.live()?;
        self.journal = None;
        let rows = smd_engine::journal(&root)?;
        self.expose_journal(root, rows)
    }

    fn expose_journal(&mut self, root: PathBuf, mut rows: Vec<Outcome>) -> Reply {
        self.journal_epoch += 1;
        let mut ids = Vec::new();
        for entry in &mut rows {
            for recovery in &mut entry.recoveries {
                if recovery.restored {
                    recovery.id.clear();
                } else {
                    let ticket = ids.len().to_string();
                    ids.push(std::mem::replace(&mut recovery.id, ticket));
                }
            }
        }
        let result = json!({
            "root":root.to_string_lossy(), "rows":wire(&rows)?,
            "epoch":self.journal_epoch, "windows":cfg!(windows)
        });
        self.journal = Some(Journal { root, ids });
        Ok(result)
    }

    pub(super) fn recovery(&self, epoch: u64, index: usize) -> Result<(PathBuf, String), String> {
        self.live()?;
        self.journal
            .as_ref()
            .filter(|_| epoch == self.journal_epoch)
            .and_then(|j| j.ids.get(index).map(|id| (j.root.clone(), id.clone())))
            .ok_or_else(|| "Refresh the journal / 请刷新日志".into())
    }
}

#[tauri::command]
pub(super) async fn new_scan(app: AppHandle) -> Reply {
    worker(app, |s, _, _| {
        s.live()?;
        s.clear();
        s.root = None;
        s.remember = false;
        s.external = false;
        s.welcome()
    })
    .await
}

#[tauri::command]
pub(super) async fn clear_recent(app: AppHandle) -> Reply {
    worker(app, |s, _, _| {
        s.live()?;
        smd_engine::clear_recent_roots()?;
        s.recent.clear();
        s.remember = false;
        s.recent_epoch += 1;
        Ok(Value::Null)
    })
    .await
}

#[tauri::command]
pub(super) async fn scan_home(
    app: AppHandle,
    zh: bool,
    days: u32,
    progress: Channel<Value>,
) -> Reply {
    worker(app, move |s, flag, app| {
        s.live()?;
        let root = app.path().home_dir().map_err(|e| e.to_string())?;
        if !root.is_absolute() || root.parent().is_none() {
            return Err("Choose your home folder manually / 请手动选择主目录".into());
        }
        s.root = Some(root);
        s.external = false;
        s.remember = true;
        s.refresh(zh, days, flag, Some(progress))
    })
    .await
}

#[tauri::command]
pub(super) async fn scan_recent(
    app: AppHandle,
    epoch: u64,
    index: usize,
    zh: bool,
    days: u32,
    progress: Channel<Value>,
) -> Reply {
    worker(app, move |s, flag, _| {
        s.root = Some(s.recent_at(epoch, index)?);
        s.external = false;
        s.remember = true;
        s.refresh(zh, days, flag, Some(progress))
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum SystemPage {
    Trash,
    Apps,
}

#[tauri::command]
pub(super) async fn open_system(app: AppHandle, page: SystemPage) -> Reply {
    worker(app, move |s, _, _| {
        s.live()?;
        let result = match page {
            SystemPage::Trash => smd_platform::open_trash(),
            SystemPage::Apps => smd_platform::open_apps(),
        };
        result.map(|_| Value::Null).map_err(|e| e.to_string())
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum LogSource {
    Current,
    Choose,
    Reload,
}

#[tauri::command]
pub(super) async fn journal(app: AppHandle, source: LogSource) -> Reply {
    worker(app, move |s, _, app| {
        s.live()?;
        let previous = match source {
            LogSource::Current => s.root.clone(),
            LogSource::Reload => s.journal.as_ref().map(|j| j.root.clone()),
            LogSource::Choose => None,
        };
        let root = if let Some(root) = previous {
            root
        } else {
            let Some(picked) = app.dialog().file().blocking_pick_folder() else {
                return Ok(Value::Null);
            };
            picked.into_path().map_err(|e| e.to_string())?
        };
        // The journal can be opened without inspecting this directory, even
        // if the prior scan was interrupted or its snapshot has been discarded.
        s.journal_rows(root)
    })
    .await
}

#[tauri::command]
pub(super) async fn restore_entry(app: AppHandle, epoch: u64, index: usize, zh: bool) -> Reply {
    worker(app, move |s,flag,app|{
        let (root,id) = s.recovery(epoch,index)?;
        let plan = smd_engine::preview_restore_with_cancel(&root,&id,flag)?;
        if plan.recovery.id != id || plan.recovery.restored {
            smd_engine::discard(&root,&plan.plan_id)?;
            return Err("Receipt changed. Reload the journal. / 凭据已变更，请刷新日志。".into());
        }
        let message = if zh {
            format!("确认还原到原位置？\n{}\n如果同名文件已存在，将停止还原。",plan.recovery.path)
        } else {
            format!("Restore to the original location?\n{}\nAn existing file at this location will block the restore.",plan.recovery.path)
        };
        if !ask(app,zh,message) {
            smd_engine::discard(&root,&plan.plan_id)?;
            return Ok(Value::Null);
        }
        if let Err(reason) = check_cancel(flag) {
            smd_engine::discard(&root,&plan.plan_id)?;
            return Err(reason);
        }
        s.clear();
        s.journal = Some(Journal{root:root.clone(),ids:Vec::new()});
        let restored = smd_engine::restore_with_cancel(&root,&id,&plan.plan_id,flag);
        if restored.is_err() { let _ = smd_engine::discard(&root,&plan.plan_id); }
        let mut row = restored?;
        row.recoveries.clear();
        wire(&row)
    }).await
}

#[tauri::command]
pub(super) async fn stage_update(app: AppHandle, ticket: u64, zh: bool) -> Reply {
    worker(app, move |s,flag,app|{
        s.live()?;
        let release = s.release.take().filter(|_| ticket==s.release_epoch)
            .ok_or("Verify the release first / 请先验证发布包")?;
        let prompt = if zh {"选择暂存位置的父目录"} else {"Choose a parent folder for staging"};
        let Some(picked) = app.dialog().file().set_title(prompt).blocking_pick_folder() else {
            return Ok(Value::Null);
        };
        let parent = picked.into_path().map_err(|e|e.to_string())?;
        let destination = parent.join(format!("SuckMyDisk-{}",release.checked.version));
        let message = if zh {
            format!("将已验签的版本解包到新目录？\n{}\n不会覆盖或启动程序。", destination.display())
        } else {
            format!("Extract the verified release to a new directory?\n{}\nNo program will be overwritten or launched.",destination.display())
        };
        if !ask(app,zh,message) {return Ok(Value::Null);}
        check_cancel(flag)?;
        let staged = smd_engine::update::stage_checked(
            &release.dir, option_env!("SMD_UPDATE_PUBLIC_KEY"), true, &destination, &release.checked,
        )?;
        Ok(json!({"version":staged.update.version,"directory":staged.directory.to_string_lossy()}))
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use smd_engine::{Item, Recovery};

    #[test]
    fn only_the_current_journal_can_exchange_indexes_for_active_receipts() {
        let mut s = Session::default();
        let sample = Outcome {
            ts: "2030-01-01".into(),
            item_id: "sample".into(),
            label: "Some file".into(),
            status: "done".into(),
            message: String::new(),
            path: None,
            restore: None,
            free_before: u64::MAX,
            free_after: 1,
            action: "trash".into(),
            recoveries: vec![
                Recovery {
                    id: "native-only".into(),
                    path: "a".into(),
                    restored: false,
                },
                Recovery {
                    id: "unused-handle".into(),
                    path: "b".into(),
                    restored: true,
                },
            ],
        };
        let first = s.expose_journal("sample".into(), vec![sample]).unwrap();
        let epoch = first["epoch"].as_u64().unwrap();
        assert!(!first.to_string().contains("native-only"));
        assert!(!first.to_string().contains("unused-handle"));
        assert_eq!(first["rows"][0]["recoveries"][0]["id"], "0");
        assert_eq!(first["rows"][0]["recoveries"][1]["id"], "");
        assert_eq!(first["rows"][0]["freeBefore"], u64::MAX.to_string());
        assert_eq!(
            s.recovery(epoch, 0).unwrap(),
            ("sample".into(), "native-only".into())
        );
        assert!(s.recovery(epoch, 1).is_err());
        assert!(s.recovery(epoch, usize::MAX).is_err());
        s.demo = true;
        assert!(s.recovery(epoch, 0).is_err());
        assert!(s.welcome().is_err());
        assert!(s.journal_rows("invalid".into()).is_err());
        s.demo = false;
        let next = s.expose_journal("other".into(), vec![]).unwrap();
        assert_ne!(epoch, next["epoch"]);
        assert!(s.recovery(epoch, 0).is_err());
        s.clear();
        assert!(s.journal.is_none());
    }

    #[test]
    fn only_predefined_system_destinations_and_log_sources_can_deserialize() {
        for value in ["trash", "apps"] {
            assert!(serde_json::from_value::<SystemPage>(json!(value)).is_ok());
        }
        for value in ["reload", "choose", "current"] {
            assert!(serde_json::from_value::<LogSource>(json!(value)).is_ok());
        }
        for v in [
            json!("file:///tmp/foreign"),
            json!("ms-settings:privacy"),
            json!({"root":"/tmp"}),
            json!(1),
            Value::Null,
        ] {
            assert!(serde_json::from_value::<SystemPage>(v.clone()).is_err());
            assert!(serde_json::from_value::<LogSource>(v).is_err());
        }
    }

    #[test]
    fn native_confirmation_uses_real_actions_and_prioritizes_irreversible_steps() {
        let mut plan = Preview {
            plan_id: String::new(),
            generation: String::new(),
            expires_at: String::new(),
            freed: 0,
            recycled_bytes: 100,
            linked_bytes: 10,
            warnings: vec![],
            items: vec![
                Item {
                    label: "output".into(),
                    action: Action::Delete { path: "out".into() },
                    ..Default::default()
                };
                6
            ],
        };
        assert!(confirmation(&plan, Path::new("demo"), false).contains("Trash"));
        plan.items.push(Item {
            label: "prune\ncommand".into(),
            action: Action::Compound {
                actions: vec![Action::Command {
                    argv: vec!["concealed".into()],
                    cwd: None,
                }],
            },
            ..Default::default()
        });
        plan.items.push(Item {
            label: "history".into(),
            action: Action::Erase {
                db: "History".into(),
                sql: vec!["internal SQL".into()],
            },
            ..Default::default()
        });
        let en = confirmation(&plan, Path::new("demo"), false);
        assert!(en.contains("permanently"));
        assert!(en.contains("prune command"));
        assert!(en.contains("history"));
        assert!(!en.contains("internal SQL") && !en.contains("concealed"));
        let zh = confirmation(&plan, Path::new("demo"), true);
        assert!(zh.contains("2 项包含"));
        assert!(zh.contains("另有 3 项"));
    }
}
