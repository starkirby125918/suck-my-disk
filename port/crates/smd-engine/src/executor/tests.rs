use super::*;
#[test]
fn selected_siblings_count_shared_storage_once_and_keep_outside_references() {
    let f = tempfile::tempdir().unwrap();
    let root = f.path().join("tree");
    let a = root.join("one");
    let b = root.join("two");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(a.join("payload"), vec![1; 100_000]).unwrap();
    fs::hard_link(a.join("payload"), b.join("peer")).unwrap();
    let scan = || smd_platform::index(&root, 2, &AtomicBool::new(false)).unwrap();
    let index = scan();
    let both = vec![
        item("a", a.to_str().unwrap()),
        item("b", b.to_str().unwrap()),
    ];
    let bytes = index.summary.allocated_bytes;
    assert!(bytes > 0);
    assert_eq!(recycle_totals(&index, &both[..1]).unwrap(), (bytes, bytes));
    assert_eq!(recycle_totals(&index, &both).unwrap(), (bytes, 0));
    fs::hard_link(a.join("payload"), f.path().join("outside")).unwrap();
    assert_eq!(recycle_totals(&scan(), &both).unwrap(), (bytes, bytes));
}
use std::fs;

fn item(id: &str, path: &str) -> Item {
    Item {
        id: id.into(),
        path: Some(path.into()),
        tier: Tier::Regenerable,
        action: Action::Delete { path: path.into() },
        ..Default::default()
    }
}
fn report(items: Vec<Item>) -> Report {
    Report {
        created_at: iso_time(0),
        volume_total: 4096,
        volume_free: 0,
        scanned: 4096,
        things: vec![Thing {
            items,
            ..Default::default()
        }],
        language: None,
    }
}
fn outcome() -> Outcome {
    Outcome {
        ts: iso_time(0),
        item_id: String::new(),
        label: String::new(),
        status: "pending".into(),
        message: String::new(),
        path: None,
        restore: None,
        free_before: 0,
        free_after: 0,
        action: "compound".into(),
        recoveries: Vec::new(),
    }
}

#[test]
fn covered_selection_is_applied_once_and_cycles_are_rejected() {
    let mut parent = item("cache", "root/cache");
    parent.covers = vec!["part".into()];
    parent.estimate = 300;
    let mut child = item("part", "root/cache/part");
    child.estimate = 100;
    let ids = vec!["part".into(), "cache".into(), "cache".into()];
    let selected = select(&report(vec![child.clone(), parent.clone()]), &ids).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].estimate, 300);
    child.covers.push("cache".into());
    assert!(select(&report(vec![parent, child]), &ids).is_err());
}

#[test]
fn unknown_ids_ambiguous_defaults_and_overlapping_paths_fail_closed() {
    for rows in [
        vec![item("a", "a")],
        vec![item("a", "a"), item("a", "other"), item("b", "b")],
        vec![item("a", "a"), item("b", "a/b")],
        vec![
            item("a", "a"),
            Item {
                id: "b".into(),
                ..Default::default()
            },
        ],
    ] {
        assert!(select(&report(rows), &["a".into(), "b".into()]).is_err());
    }
    assert!(
        select(
            &report(vec![item("a", "tree/dir"), item("b", "tree/dir-extra")]),
            &["a".into(), "b".into()]
        )
        .is_ok()
    );
}

#[test]
fn history_and_downloads_cannot_partially_commit_the_same_database() {
    let make = |id: &str| Item {
        id: id.into(),
        tier: Tier::Erase,
        action: Action::Erase {
            db: "History".into(),
            sql: vec![],
        },
        ..Default::default()
    };
    let r = report(vec![make("history"), make("downloads")]);
    assert!(select(&r, &["history".into(), "downloads".into()]).is_err());
    assert_eq!(select(&r, &["history".into()]).unwrap().len(), 1);
}

#[test]
fn stop_inside_compound_never_starts_remaining_actions() {
    let stop = AtomicBool::new(false);
    let target = Item {
        action: Action::DeleteAll {
            paths: vec!["one".into(), "two".into(), "three".into()],
        },
        tier: Tier::Regenerable,
        ..Default::default()
    };
    let mut invoked = Vec::new();
    let mut result = outcome();
    let err = run_steps(steps(&target).unwrap(), &stop, &mut result, |_, s| {
        invoked.push(s.path().to_path_buf());
        stop.store(true, Ordering::Release);
        Ok("one".into())
    })
    .unwrap_err();
    assert!(err.starts_with("1 steps"));
    assert_eq!(result.status, "stopped");
    assert_eq!(invoked, vec![Path::new("one")]);
}

#[test]
fn failed_step_does_not_mask_partial_progress_or_launch_the_rest() {
    let stop = AtomicBool::new(false);
    let mut result = outcome();
    let steps = (0..3)
        .map(|_| Step::Recycle(Path::new("synthetic")))
        .collect();
    let err = run_steps(steps, &stop, &mut result, |i, _| match i {
        0 => Ok("first".into()),
        1 => Err("blocked".into()),
        _ => panic!("later action ran"),
    })
    .unwrap_err();
    assert_eq!(result.status, "failed");
    assert!(err.contains("blocked") && err.starts_with("1 steps"));
}

#[test]
fn running_browser_and_background_helpers_block_cleanup() {
    for (app, name) in [
        ("chrome", "chrome.exe"),
        ("chrome", "google-chrome"),
        ("firefox", "firefox-bin"),
        ("msedge", "msedge.exe"),
        ("brave", "brave-browser"),
        ("studio", "Studio.AppImage"),
    ] {
        let row = Item {
            app: Some(app.into()),
            ..Default::default()
        };
        assert!(app_matches(&row, name), "{name}");
        assert!(!app_matches(&row, "chromeviewer"));
    }
}

#[test]
fn uv_and_uvx_never_wait_for_their_own_tools() {
    let row = item("uv:clean", "synthetic");
    for name in ["uv.exe", "uvx", "uv", "UVX.EXE"] {
        assert!(app_matches(&row, name));
    }
    assert!(!app_matches(&row, "uvicorn"));
}
#[test]
fn unknown_process_list_never_preselects_bun() {
    let mut row = item("cache:bun", "synthetic");
    row.preselected = true;
    veto(&mut row, Err(&String::from("denied")), true);
    assert!(!row.preselected);
    assert_eq!(row.warnings.len(), 1);
}
#[test]
fn a_running_bun_process_is_not_an_unrelated_cache_tool() {
    let row = item("cache:bun", "synthetic");
    assert!(app_matches(&row, "bun.exe"));
    assert!(!app_matches(&row, "bundle"));
}

#[test]
fn protected_locations_block_even_manually_constructed_targets() {
    let d = tempfile::tempdir().unwrap();
    for name in [
        ".ssh",
        ".gnupg",
        ".dsh",
        ".git",
        ".aws",
        "Windows",
        "OneDrive - Team",
        "Archive.photoslibrary",
        "Keychains",
        "smd-port",
    ] {
        assert!(guard::denied(&d.path().join(name).join("child")), "{name}");
    }
    assert!(!guard::denied(&d.path().join("Archive.photoslibrary-copy")));
    assert!(guard::denied(&d.path().join("child/../other")));
    assert!(guard::denied(Path::new("relative")));
}

#[test]
fn replacing_a_directory_or_adding_a_descendant_invalidates_its_proof() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("output");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("file"), b"original").unwrap();
    let target = item("output", path.to_str().unwrap());
    let read = || {
        proof(
            &smd_platform::index(d.path(), 1, &AtomicBool::new(false)).unwrap(),
            &target,
        )
        .unwrap()
    };
    let original = read();
    fs::rename(&path, d.path().join("saved")).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("file"), b"original").unwrap();
    let replaced = read();
    assert_ne!(original, replaced);
    fs::write(path.join("second"), b"new").unwrap();
    assert_ne!(replaced, read());
}

#[test]
fn corrupted_git_index_blocks_an_untracked_candidate() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join(".git")).unwrap();
    fs::write(d.path().join(".git/index"), b"not an index").unwrap();
    let candidate = d.path().join("dist");
    fs::create_dir(&candidate).unwrap();
    assert!(guard::git_tracked(&candidate));
    assert!(!guard::git_ignored(&candidate));
}

#[test]
fn original_wire_format_uses_numbers_objects_and_omitted_optionals() {
    let report = report(vec![Item::default(), item("art", "fixture")]);
    let wire = serde_json::to_value(&report).unwrap();
    assert_eq!(wire["createdAt"], "1970-01-01T00:00:00Z");
    assert!(wire.get("language").is_none());
    let first = &wire["things"][0]["items"][0];
    assert_eq!(first["action"], serde_json::json!({"none":{}}));
    assert_eq!(first["tier"], 3);
    assert!(first.get("path").is_none());
    assert_eq!(
        serde_json::from_value::<Report>(wire).unwrap().things,
        report.things
    );
}
