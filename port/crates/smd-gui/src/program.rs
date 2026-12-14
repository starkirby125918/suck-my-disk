//! The WebView supplies a row number within the current report. Only the
//! native engine may determine which exact executable, if any, is in use.
use super::{AppHandle, Reply, Session, check_cancel, worker};
use serde::Deserialize;
use serde_json::Value;
use smd_engine::{Action, Report, Tier};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    epoch: u64,
    index: usize,
}

fn candidate(report: &Report, index: usize) -> Option<&str> {
    let (group, item) = report
        .things
        .iter()
        .flat_map(|t| t.items.iter().map(move |i| (t, i)))
        .nth(index)?;
    let Action::Delete { path } = &item.action else {
        return None;
    };
    (group.kind == "project"
        && item.tier == Tier::Regenerable
        && item.restore.is_some()
        && matches!(
            Path::new(path).file_name().and_then(|s| s.to_str()),
            Some(".venv" | "venv" | "node_modules" | "target" | ".build")
        )
        && item.path.as_ref() == Some(path)
        && item.id.strip_prefix("art:") == Some(path))
    .then_some(item.id.as_str())
}

fn describe(path: &Path, pid: u32, zh: bool) -> Option<String> {
    let name = path.to_str()?;
    if pid == 0
        || !path.is_absolute()
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    Some(if zh {
        format!(
            "向这个程序发送退出请求？\n\n{name}\nPID {pid}\n\n未保存的工作可能丢失。请先保存。程序可能不响应。发送后只会重新扫描，不会自动清理。"
        )
    } else {
        format!(
            "Ask this program to exit?\n\n{name}\nPID {pid}\n\nSave your work first. Unsaved changes may be lost. The program may ignore the request. A new scan will start without running cleanup."
        )
    })
}

fn consent_label(zh: bool) -> &'static str {
    if zh {
        "发送退出请求"
    } else {
        "Request exit"
    }
}

fn approved(result: MessageDialogResult, zh: bool, cancel: &AtomicBool) -> bool {
    check_cancel(cancel).is_ok()
        && matches!(result,MessageDialogResult::Custom(label) if label == consent_label(zh))
}

fn confirm(app: &AppHandle, path: &Path, pid: u32, zh: bool, cancel: &AtomicBool) -> bool {
    let Some(message) = describe(path, pid, zh) else {
        return false;
    };
    if check_cancel(cancel).is_err() {
        return false;
    }
    // The first/default button and the cancel/escape response both decline.
    // A generic affirmative result cannot substitute for the named action.
    let (keep, dismiss) = if zh {
        ("保持运行", "取消")
    } else {
        ("Keep running", "Cancel")
    };
    let result = app
        .dialog()
        .message(message)
        .title("SuckMyDisk")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            keep.into(),
            consent_label(zh).into(),
            dismiss.into(),
        ))
        .blocking_show_with_result();
    approved(result, zh, cancel)
}

impl Session {
    fn request_close(
        &mut self,
        selection: Selection,
        cancel: &AtomicBool,
        ask: impl FnOnce(&Path, u32) -> bool,
    ) -> Reply {
        let snapshot = self.snapshot(selection.epoch)?;
        if snapshot.options.external {
            return Err("Only local project folders / 仅限本地项目目录".into());
        }
        self.require_fresh()?;
        check_cancel(cancel)?;
        let id = candidate(&snapshot.report, selection.index)
            .ok_or("Choose a project artifact / 请选择项目产物")?;
        let sent = smd_engine::request_close(snapshot, id, cancel, |path, pid| {
            ask(path, pid) && self.require_fresh().is_ok() && check_cancel(cancel).is_ok()
        })?;
        if sent {
            // Dropping the previous review also revokes the stored plan.
            self.clear();
        }
        Ok(Value::Bool(sent))
    }
}

#[tauri::command]
pub(super) async fn request_close(app: AppHandle, selection: Selection) -> Reply {
    worker(app, move |session, cancel, app| {
        let zh = session.zh;
        session.request_close(selection, cancel, |path, pid| {
            confirm(app, path, pid, zh, cancel)
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use smd_engine::{Item, Thing};
    use std::sync::atomic::Ordering;

    #[test]
    fn reject_program_paths_pids_and_spoofed_confirmation_from_the_webview() {
        let input = json!({"epoch":9,"index":1});
        assert!(serde_json::from_value::<Selection>(input.clone()).is_ok());
        for field in ["pid", "path", "executable", "confirm", "root", "exitCode"] {
            let mut extra = input.clone();
            extra[field] = json!(1);
            assert!(serde_json::from_value::<Selection>(extra).is_err());
        }
        let mut demo = Session {
            demo: true,
            ..Default::default()
        };
        assert!(
            demo.request_close(
                Selection { epoch: 9, index: 1 },
                &AtomicBool::new(false),
                |_, _| panic!("No native prompt in demo")
            )
            .is_err()
        );
        let mut read_only = Session {
            read_only_index: Some(crate::tests::tree()),
            epoch: 9,
            ..Default::default()
        };
        assert!(read_only.display_index(9).is_ok());
        assert!(
            read_only
                .request_close(
                    Selection { epoch: 9, index: 1 },
                    &AtomicBool::new(false),
                    |_, _| panic!("No native prompt for an unsaved report")
                )
                .is_err()
        );
    }

    #[test]
    fn process_prompt_names_the_verified_executable_and_default_and_cancel_both_refuse() {
        let path = std::env::temp_dir().join("fixture 演示").join("tool.exe");
        let cancel = AtomicBool::new(false);
        for zh in [false, true] {
            let prompt = describe(&path, 8123, zh).unwrap();
            assert!(prompt.contains("PID 8123") && prompt.contains(path.to_str().unwrap()));
            assert!(prompt.contains(if zh { "未保存" } else { "Unsaved" }));
            for response in [
                MessageDialogResult::Cancel,
                MessageDialogResult::Ok,
                MessageDialogResult::Yes,
                MessageDialogResult::No,
                MessageDialogResult::Custom("保持运行".into()),
                MessageDialogResult::Custom("Keep running".into()),
                MessageDialogResult::Custom(consent_label(!zh).into()),
            ] {
                assert!(!approved(response, zh, &cancel));
            }
            let explicit = MessageDialogResult::Custom(consent_label(zh).into());
            assert!(approved(explicit.clone(), zh, &cancel));
            cancel.store(true, Ordering::Release);
            assert!(!approved(explicit, zh, &cancel));
            cancel.store(false, Ordering::Release);
        }
        assert!(describe(&path, 0, false).is_none());
        assert!(describe(Path::new("relative"), 8123, false).is_none());
        assert!(describe(&path.join("tool\nPID 123"), 8123, false).is_none());
        assert!(describe(&path.join("tool\u{202e}exe"), 8123, false).is_none());
    }

    #[test]
    fn only_an_exact_rebuildable_project_artifact_can_request_exit() {
        let mut report = Report {
            created_at: String::new(),
            volume_total: 1,
            volume_free: 1,
            scanned: 0,
            things: vec![Thing {
                kind: "project".into(),
                items: vec![
                    Item::default(),
                    Item {
                        id: "art:folder/target".into(),
                        path: Some("folder/target".into()),
                        tier: Tier::Regenerable,
                        action: Action::Delete {
                            path: "folder/target".into(),
                        },
                        restore: Some("cargo build".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            language: None,
        };
        assert_eq!(candidate(&report, 1), Some("art:folder/target"));
        assert!(candidate(&report, 0).is_none() && candidate(&report, usize::MAX).is_none());
        report.things[0].kind = "devCache".into();
        assert!(candidate(&report, 1).is_none());
        report.things[0].kind = "project".into();
        let original = report.things[0].items[1].clone();
        for item in [
            Item {
                tier: Tier::Yours,
                ..original.clone()
            },
            Item {
                path: Some("elsewhere".into()),
                ..original.clone()
            },
            Item {
                restore: None,
                ..original.clone()
            },
            Item {
                action: Action::Trash {
                    path: "folder/target".into(),
                },
                ..original.clone()
            },
            Item {
                id: "art:folder/out".into(),
                path: Some("folder/out".into()),
                action: Action::Delete {
                    path: "folder/out".into(),
                },
                ..original.clone()
            },
        ] {
            report.things[0].items[1] = item;
            assert!(candidate(&report, 1).is_none());
        }
    }
}
