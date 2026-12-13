//! Spawn isolated test processes. Never mutate the cargo test runner's
//! environment or consult a real application database.
use smd_engine::{Options, inspect, load, load_scan, refresh, save_scan};
use smd_engine::{
    clear_recent_roots, inspect_with_progress, recent_roots, remember_root, verify_recent_root,
};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn isolated(test: &str, check: impl FnOnce(&Path)) {
    if std::env::var_os("SMD_STATE_CHECK").as_deref() == Some(std::ffi::OsStr::new(test)) {
        let temp = std::env::temp_dir();
        let state = temp.join("smd-port");
        assert_eq!(std::env::var_os("SMD_HOME").unwrap(), state.as_os_str());
        assert!(!state.exists());
        let scope = temp.join("synthetic");
        fs::create_dir(&scope).unwrap();
        check(&scope);
        return;
    }
    let sandbox = tempfile::tempdir().unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .env("SMD_STATE_CHECK", test)
        .env("SMD_HOME", sandbox.path().join("smd-port"))
        .env("TMPDIR", sandbox.path())
        .env("TMP", sandbox.path())
        .env("TEMP", sandbox.path())
        .env_remove("XDG_RUNTIME_DIR")
        .args(["--exact", test])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    assert!(sandbox.path().join("smd-port/smd.sqlite").is_file());
}

#[test]
fn recent_folders_are_explicit_bounded_and_cannot_authorize_a_replacement() {
    isolated(
        "recent_folders_are_explicit_bounded_and_cannot_authorize_a_replacement",
        |root| {
            let flag = AtomicBool::new(false);
            let options = Options::default();
            let dirs = (0..10)
                .map(|i| root.join(format!("project {i}")))
                .collect::<Vec<_>>();
            for path in &dirs {
                fs::create_dir(path).unwrap();
            }
            let scanned = inspect(&dirs[9], &options, &flag).unwrap();
            assert!(recent_roots().unwrap().is_empty());
            for path in &dirs {
                remember_root(path).unwrap();
            }
            let rows = recent_roots().unwrap();
            assert_eq!(rows, dirs[2..].iter().rev().cloned().collect::<Vec<_>>());
            remember_root(&dirs[5]).unwrap();
            assert_eq!(recent_roots().unwrap().len(), 8);
            assert_eq!(recent_roots().unwrap()[0], dirs[5]);
            verify_recent_root(&dirs[5]).unwrap();
            fs::rename(&dirs[5], root.join("original")).unwrap();
            fs::create_dir(&dirs[5]).unwrap();
            assert!(verify_recent_root(&dirs[5]).is_err());
            clear_recent_roots().unwrap();
            assert!(recent_roots().unwrap().is_empty());
            assert!(verify_recent_root(&dirs[9]).is_err());
            assert_eq!(
                load(&dirs[9], &options).unwrap().unwrap().generation,
                scanned.generation
            );
        },
    );
}

#[test]
fn cancellation_from_progress_does_not_publish_or_replace_the_last_report() {
    isolated(
        "cancellation_from_progress_does_not_publish_or_replace_the_last_report",
        |root| {
            let stop = AtomicBool::new(false);
            let options = Options::default();
            let before = inspect(root, &options, &stop).unwrap();
            fs::write(root.join("added"), b"x").unwrap();
            let r = inspect_with_progress(root, &options, &stop, &|_| {
                stop.store(true, std::sync::atomic::Ordering::Release)
            });
            assert!(r.is_err());
            assert_eq!(
                load(root, &options).unwrap().unwrap().generation,
                before.generation
            );
        },
    );
}

#[test]
fn refuses_an_unrelated_process_target_without_prompting() {
    isolated(
        "refuses_an_unrelated_process_target_without_prompting",
        |root| {
            let stop = AtomicBool::new(false);
            let file = root.join("demo.AppImage");
            fs::write(&file, b"synthetic").unwrap();
            let snapshot = inspect(root, &Options::default(), &stop).unwrap();
            let item = snapshot
                .report
                .things
                .iter()
                .find(|t| t.kind == "app")
                .unwrap()
                .items
                .first()
                .unwrap();
            for id in [&item.id[..], "art:../../", "invalid"] {
                assert!(
                    smd_engine::request_close(&snapshot, id, &stop, |_, _| panic!(
                        "no such target"
                    ))
                    .is_err()
                );
            }
            assert_eq!(fs::read(file).unwrap(), b"synthetic");
        },
    );
}

#[test]
fn snapshot_round_trip_keeps_every_native_row_and_hardlink() {
    isolated(
        "snapshot_round_trip_keeps_every_native_row_and_hardlink",
        |root| {
            let folder = root.join("x/y");
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join("z.bin");
            fs::write(&path, vec![13; 2 << 20]).unwrap();
            fs::hard_link(&path, root.join("另一个名字")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                for name in [b"bad-\xff", b"bad-\xfe"] {
                    fs::write(
                        folder.join(std::ffi::OsStr::from_bytes(name)),
                        b"nonunicode",
                    )
                    .unwrap();
                }
            }
            let index = smd_platform::index(root, 2, &AtomicBool::new(false)).unwrap();
            save_scan(&index).unwrap();
            let restored = load_scan(root).unwrap().unwrap();
            assert_eq!(restored, index);
            assert!(
                restored
                    .entries
                    .iter()
                    .any(|n| n.path == path && n.links == 2)
            );
            assert_eq!(restored.summary.files, restored.summary.unique_files + 1);
        },
    );
}

#[test]
fn cancelled_refresh_preserves_the_last_complete_generation() {
    isolated(
        "cancelled_refresh_preserves_the_last_complete_generation",
        |root| {
            fs::write(root.join("initial"), b"sample").unwrap();
            let options = Options::default();
            let before = inspect(root, &options, &AtomicBool::new(false)).unwrap();
            let path = root.join("new");
            fs::write(&path, b"second").unwrap();
            assert!(refresh(&before, &[path], &AtomicBool::new(true)).is_err());
            let current = load(root, &options).unwrap().unwrap();
            assert_eq!(current.generation, before.generation);
            assert_eq!(current.index, before.index);
        },
    );
}

#[test]
fn saved_refresh_reloads_and_keeps_growing_after_restart() {
    isolated(
        "saved_refresh_reloads_and_keeps_growing_after_restart",
        |root| {
            let flag = AtomicBool::new(false);
            let options = Options::default();
            let nested = root.join("folder");
            fs::create_dir(&nested).unwrap();
            let mut previous = inspect(root, &options, &flag).unwrap().generation;
            for step in 0..10 {
                let old = load(root, &options).unwrap().unwrap();
                assert_eq!(previous, old.generation);
                let path = nested.join(format!("piece-{step}"));
                fs::write(&path, vec![0; step * 2000 + 1]).unwrap();
                let newer = refresh(&old, &[path], &flag).unwrap();
                assert_ne!(newer.generation, previous);
                let oracle = smd_platform::index(root, 1, &flag).unwrap();
                assert_eq!(newer.index.entries, oracle.entries);
                assert_eq!(newer.index.summary, oracle.summary);
                assert_eq!(newer.index.summary.files, step as u64 + 1);
                previous = newer.generation;
            }
        },
    );
}

#[test]
fn older_snapshot_cannot_override_a_newer_full_scan() {
    isolated("older_snapshot_cannot_override_a_newer_full_scan", |root| {
        let flag = AtomicBool::new(false);
        let options = Options::default();
        let original = inspect(root, &options, &flag).unwrap();
        fs::create_dir(root.join("independent")).unwrap();
        fs::write(root.join("independent/data"), b"other worker").unwrap();
        let _other = inspect(root, &options, &flag).unwrap();
        fs::write(root.join("leaf"), b"data").unwrap();
        let next = refresh(&original, &[root.join("leaf")], &flag).unwrap();
        assert_eq!(
            next.index.entries,
            smd_platform::index(root, 1, &flag).unwrap().entries
        );
        assert!(smd_engine::preview(&original, &[]).is_err());
        assert!(
            load(
                root,
                &Options {
                    zh: true,
                    ..options
                }
            )
            .unwrap()
            .is_none()
        );
    });
}
