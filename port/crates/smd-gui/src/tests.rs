use super::*;
use smd_core::{Node, Summary};

fn node(path: PathBuf, bytes: u64, is_dir: bool) -> Node {
    Node {
        path,
        is_dir,
        bytes,
        logical: bytes,
        modified: 0,
        id: 1 << 104,
        links: 1,
        incomplete: false,
    }
}

pub(super) fn tree() -> Index {
    let root = PathBuf::from("fixture");
    let mut entries = vec![
        node(root.join("a"), 123, true),
        node(root.join("a/测试"), u64::MAX, false),
        node(root.join("aa"), 123, true),
        node(root.join("aa/sibling"), 321, false),
    ];
    for n in 1..=100 {
        entries.push(node(root.join(format!("d{n:03}")), n, false));
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Index {
        root,
        entries,
        volume_free: 0,
        volume_total: 1,
        volume_id: String::new(),
        summary: Summary::default(),
    }
}

#[test]
fn webview_keeps_integer_precision_in_nested_values() {
    let v = wire(&json!({
        "things":[{"items":[{"bytes":u64::MAX}]}], "summary": Summary {
            allocated_bytes:(1<<53)+1, ..Summary::default()
        }, "preselected": false,
    }))
    .unwrap();
    assert_eq!(v["summary"]["allocated_bytes"], "9007199254740993");
    assert_eq!(v["things"][0]["items"][0]["bytes"], "18446744073709551615");
    assert_eq!(v["preselected"], false);
}

#[test]
fn listing_is_bounded_and_ties_are_stable() {
    let index = tree();
    let first = page(&index, 0, 0).unwrap();
    assert_eq!(first["count"], 102);
    assert_eq!(first["rows"].as_array().unwrap().len(), 100);
    assert_eq!(first["rows"][0]["name"], "a");
    assert_eq!(first["rows"][1]["name"], "aa");
    assert_eq!(first["rows"][2]["name"], "d100");
    let next = page(&index, 0, 100).unwrap();
    assert_eq!(next["rows"].as_array().unwrap().len(), 2);
    assert_eq!(next["rows"][1]["name"], "d001");
    assert_eq!(page(&index, 0, usize::MAX).unwrap()["rows"], json!([]));
}

#[test]
fn drill_down_checks_parent_type_and_exact_components() {
    let index = tree();
    let listing = page(&index, 1, 0).unwrap();
    assert_eq!(listing["count"], 1);
    assert_eq!(listing["rows"][0]["name"], "测试");
    assert_eq!(listing["rows"][0]["bytes"], u64::MAX.to_string());
    assert!(page(&index, 2, 0).is_err());
    assert!(page(&index, usize::MAX, 0).is_err());
}

pub(super) fn plan() -> Pending {
    let plan = Preview {
        plan_id: String::new(),
        generation: "scan-1".into(),
        expires_at: String::new(),
        items: vec![],
        freed: 0,
        recycled_bytes: 0,
        linked_bytes: 0,
        warnings: vec![],
    };
    Pending {
        plan,
        root: PathBuf::new(),
        ticket: "single".into(),
    }
}

#[test]
fn preview_is_one_use_and_lost_after_rescan_or_mismatch() {
    let mut session = Session {
        current: Some(plan()),
        ..Default::default()
    };
    assert!(session.take_plan("wrong").is_err());
    assert!(session.take_plan("single").is_err());
    session.current = Some(plan());
    assert!(session.take_plan("single").is_ok());
    assert!(session.take_plan("single").is_err());
    session.current = Some(plan());
    session.clear();
    assert_eq!(session.epoch, 1);
    assert!(session.take_plan("single").is_err());
}

#[test]
fn neither_demo_nor_empty_launch_can_start_a_scan() {
    let mut session = Session::default();
    let flag = AtomicBool::new(false);
    assert!(session.refresh(false, 30, &flag, None).unwrap().is_null());
    assert!(session.refresh(false, 0, &flag, None).is_err());
    session.demo = true;
    session.current = Some(plan());
    assert_eq!(
        session.refresh(true, 30, &flag, None).unwrap(),
        json!({"demo":true})
    );
    assert!(session.live().is_err());
    assert!(session.take_plan("single").is_err());
    assert!(session.snapshot(session.epoch).is_err());
    flag.store(true, Ordering::Relaxed);
    assert!(check_cancel(&flag).is_err());
}

/// Exercise the actual engine, SQLite store and OS watcher in a child process.
/// A per-test state directory avoids touching a user's reports or global environment.
#[test]
fn desktop_revoke_and_refresh() {
    use std::{fs, process::Command, thread, time::Duration};
    let Some(path) = std::env::var_os("SMD_GUI_SESSION_TEST") else {
        let temp = std::env::temp_dir();
        let parent = temp.join(format!("smd-ui-check-{}", std::process::id()));
        fs::create_dir(&parent).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .env("SMD_GUI_SESSION_TEST", &parent)
            .env("SMD_HOME", parent.join("private"))
            .args(["--exact", "tests::desktop_revoke_and_refresh"])
            .output()
            .unwrap();
        assert_eq!(parent.parent(), Some(temp.as_path()));
        assert!(
            !fs::symlink_metadata(&parent)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::remove_dir_all(parent).unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    };
    let parent = PathBuf::from(path);
    assert_eq!(parent.parent(), Some(std::env::temp_dir().as_path()));
    assert_eq!(
        PathBuf::from(std::env::var_os("SMD_HOME").unwrap()),
        parent.join("private")
    );
    let root = parent.join("scan");
    fs::create_dir(&root).unwrap();
    let sample = root.join("Viewer.AppImage");
    fs::write(&sample, b"fixture only").unwrap();
    let flag = AtomicBool::new(false);
    let mut s = Session {
        root: Some(root.clone()),
        remember: true,
        ..Default::default()
    };
    // An occupied state path makes SQLite unavailable without requiring a
    // particular OS, account privilege or disk quota. Nothing is written to
    // the user's real state directory, including on a failed assertion.
    let state = parent.join("private");
    fs::write(&state, b"blocked").unwrap();
    s.current = Some(plan());
    let read_only = s.refresh(false, 30, &flag, None).unwrap();
    let unsaved = s.epoch;
    assert!(
        read_only["saveError"]
            .as_str()
            .unwrap()
            .contains("无法保存扫描结果")
    );
    assert_eq!(read_only["recentError"], false);
    assert_eq!(read_only["summary"]["files"], "1");
    assert!(!read_only["report"]["things"].as_array().unwrap().is_empty());
    assert!(s.snapshot.is_none());
    assert!(s.current.is_none());
    assert!(s.take_plan("single").is_err());
    assert!(s.require_fresh().is_err());
    assert!(s.review(unsaved, &["fake".into()], &flag).is_err());
    assert!(s.monitor_status(unsaved, Some(true)).is_err());
    assert!(s.monitor_status(unsaved, None).is_err());
    assert!(s.refresh_events(unsaved, false, 30, &flag).is_err());
    assert_eq!(
        page(s.display_index(unsaved).unwrap(), 0, 0).unwrap()["rows"][0]["name"],
        "Viewer.AppImage"
    );
    assert!(s.display_index(unsaved - 1).is_err());
    assert_eq!(fs::read(&state).unwrap(), b"blocked");
    fs::remove_file(&state).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let progress = Channel::new(move |body| {
        let tauri::ipc::InvokeResponseBody::Json(raw) = body else {
            panic!("Expected JSON counters")
        };
        capture
            .lock()
            .unwrap()
            .push(serde_json::from_str::<Value>(&raw).unwrap());
        Ok(())
    });
    let response = s.refresh(false, 30, &flag, Some(progress)).unwrap();
    assert!(response["saveError"].is_null());
    assert!(s.read_only_index.is_none());
    assert!(s.display_index(unsaved).is_err());
    assert!(s.snapshot(unsaved).is_err());
    {
        let counters = seen.lock().unwrap();
        assert!(counters.len() >= 2);
        assert_eq!(counters.first().unwrap()["files"], "0");
        assert_eq!(counters.last().unwrap(), &response["summary"]);
    }
    let welcome = s.welcome().unwrap();
    let epoch = welcome["epoch"].as_u64().unwrap();
    assert_eq!(s.recent_at(epoch, 0).unwrap(), root);
    assert!(s.recent_at(epoch, 1).is_err());
    assert!(s.recent_at(epoch - 1, 0).is_err());
    assert_eq!(s.journal_rows(root.clone()).unwrap()["rows"], json!([]));
    smd_engine::clear_recent_roots().unwrap();
    assert!(s.recent_at(epoch, 0).is_err());
    assert!(
        smd_engine::load(&root, &Options::default())
            .unwrap()
            .is_some()
    );
    let snapshot = s.snapshot(s.epoch).unwrap();
    let id = snapshot
        .report
        .things
        .iter()
        .find(|t| t.kind == "app")
        .unwrap()
        .items[0]
        .id
        .clone();
    // Discard one GUI preview without invalidating an independent CLI preview.
    let other = smd_engine::preview(snapshot, std::slice::from_ref(&id)).unwrap();
    for close_window in [false, true] {
        let value = s.review(s.epoch, std::slice::from_ref(&id), &flag).unwrap();
        let ticket = value["planId"].as_str().unwrap();
        let raw = s.current.as_ref().unwrap().plan.plan_id.clone();
        assert!(!value.to_string().contains(&raw));
        smd_engine::load_preview(&root, &raw).unwrap();
        if close_window {
            s.clear();
        } else {
            s.discard().unwrap();
        }
        assert!(s.take_plan(ticket).is_err());
        assert!(smd_engine::load_preview(&root, &raw).is_err());
        smd_engine::load_preview(&root, &other.plan_id).unwrap();
    }
    smd_engine::discard(&root, &other.plan_id).unwrap();
    s.refresh(false, 30, &flag, None).unwrap();
    s.monitor = monitor::Monitor::for_index(&s.snapshot(s.epoch).unwrap().index);
    let start = s.epoch;
    let previous = s.snapshot(start).unwrap().generation.clone();
    let write = root.join("new-file");
    fs::write(&write, b"first").unwrap();
    for _ in 0..100 {
        if s.monitor.changed() {
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(s.require_fresh().is_err());
    assert!(s.review(start, std::slice::from_ref(&id), &flag).is_err());
    s.refresh_events(start, false, 30, &flag).unwrap();
    assert!(s.snapshot(start).is_err());
    let fresh = s.snapshot(s.epoch).unwrap();
    assert_ne!(fresh.generation, previous);
    let oracle = smd_platform::index(&root, 1, &flag).unwrap();
    assert_eq!(fresh.index.summary, oracle.summary);
    assert_eq!(fresh.index.entries, oracle.entries);
    assert_eq!(
        smd_engine::load(&root, &fresh.options)
            .unwrap()
            .unwrap()
            .generation,
        fresh.generation
    );
    assert_eq!(fs::read(sample).unwrap(), b"fixture only");
    // Exercise both a full refresh and an OS event while SQLite is unavailable.
    // Neither may reuse the old generation or hand its watcher to an unsaved scan.
    let blocker = state.join("smd.sqlite-journal");
    for (enabled, count) in [(false, 3), (true, 4)] {
        s.monitor_status(s.epoch, Some(enabled)).unwrap();
        fs::create_dir(&blocker).unwrap();
        fs::write(root.join(format!("after-event-{count}")), b"latest").unwrap();
        if enabled {
            for _ in 0..100 {
                if s.monitor.changed() {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
            assert!(s.monitor.changed());
        }
        let prior = s.epoch;
        let response = s.refresh_events(prior, false, 30, &flag).unwrap();
        assert!(response["saveError"].is_string());
        assert_eq!(response["watch"]["active"], false);
        assert!(s.display_index(prior).is_err());
        assert!(s.snapshot(s.epoch).is_err());
        assert_eq!(s.display_index(s.epoch).unwrap().summary.files, count);
        assert!(s.monitor_status(s.epoch, Some(true)).is_err());
        fs::remove_dir(&blocker).unwrap();
        s.refresh(false, 30, &flag, None).unwrap();
        assert!(s.snapshot(s.epoch).is_ok());
        assert!(s.read_only_index.is_none());
    }
    s.clear();
    smd_engine::remember_root(&root).unwrap();
    let welcome = s.welcome().unwrap();
    let epoch = welcome["epoch"].as_u64().unwrap();
    fs::rename(&root, parent.join("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(s.recent_at(epoch, 0).is_err());
    assert!(s.snapshot.is_none());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}
