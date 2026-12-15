//! Events only invalidate snapshots. They never change the index or authorize an action.
use notify::event::{ModifyKind, RenameMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use smd_core::Index;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(any(not(windows), test))]
const MAX_WATCHES: usize = 256;
const MAX_EVENTS: usize = 1024;

#[derive(Default)]
struct Batch {
    full: bool,
    paths: BTreeSet<PathBuf>,
}

fn internal(path: &Path, state: Option<&Path>) -> bool {
    state.is_some_and(|dir| path.starts_with(dir))
        || path.iter().any(|n| n.eq_ignore_ascii_case("smd-port"))
}

impl Batch {
    fn record(&mut self, root: &Path, state: Option<&Path>, event: notify::Result<Event>) {
        if self.full {
            return;
        }
        let Ok(e) = event else {
            self.full = true;
            return;
        };
        if e.need_rescan() {
            self.full = true;
            return;
        }
        if matches!(e.kind, EventKind::Access(_)) {
            return;
        }
        if !e.paths.is_empty() && e.paths.iter().all(|p| internal(p, state)) {
            return;
        }
        let complete = match e.kind {
            EventKind::Modify(ModifyKind::Name(mode)) => {
                mode == RenameMode::Both && e.paths.len() == 2
            }
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_) => {
                !e.paths.is_empty()
            }
            _ => false,
        };
        if !complete || e.paths.len() > MAX_EVENTS {
            self.full = true;
            return;
        }
        for path in e.paths {
            if internal(&path, state) {
                // A native recursive watch also sees the app's own state
                // directory. Those writes must not invalidate the scan.
                continue;
            }
            if !path.is_absolute()
                || path == root
                || !path.starts_with(root)
                || path.components().any(|c| c == Component::ParentDir)
                || self.paths.len() >= MAX_EVENTS
            {
                self.full = true;
                return;
            }
            self.paths.insert(path);
        }
    }
}

#[derive(Default)]
pub struct Monitor {
    watcher: Option<RecommendedWatcher>,
    pending: Arc<Mutex<Batch>>,
    identity: Option<(String, u128)>,
    limited: bool,
}

impl Monitor {
    fn start(path: &Path) -> Self {
        let mut monitor = Self {
            identity: smd_platform::fingerprint(path).ok(),
            ..Self::default()
        };
        if monitor.identity.is_none() {
            return monitor;
        }
        let pending = monitor.pending.clone();
        let root = path.to_owned();
        let state = std::env::var_os("SMD_HOME").map(PathBuf::from);
        let watch = RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                if let Ok(mut batch) = pending.lock() {
                    batch.record(&root, state.as_deref(), event);
                }
            },
            Config::default().with_follow_symlinks(false),
        );
        // Windows exposes the whole subtree through one native
        // ReadDirectoryChangesW handle. Other notify backends would register
        // one watch per directory, so they keep the verified per-directory
        // subscriptions in `for_index` instead.
        #[cfg(windows)]
        let mode = RecursiveMode::Recursive;
        #[cfg(not(windows))]
        let mode = RecursiveMode::NonRecursive;
        if let Ok(mut watcher) = watch
            && watcher.watch(path, mode).is_ok()
        {
            monitor.watcher = Some(watcher);
        }
        monitor
    }

    pub fn for_index(index: &Index) -> Self {
        let mut monitor = Self::start(&index.root);
        let state = std::env::var_os("SMD_HOME").map(PathBuf::from);
        monitor.limited = index.summary.errors > 0 || index.summary.skipped > 0;
        #[cfg(not(windows))]
        if let Some(watcher) = &mut monitor.watcher {
            // Never recursively enumerate a user tree again through a second library.
            // Only subscribe to verified directories, with a hard cap on OS resources.
            for (i, node) in index.entries.iter().filter(|n| n.is_dir).enumerate() {
                if internal(&node.path, state.as_deref()) {
                    continue;
                }
                if i >= MAX_WATCHES - 1 {
                    monitor.limited = true;
                    break;
                }
                let same = smd_platform::fingerprint(&node.path)
                    .is_ok_and(|(volume, id)| volume == index.volume_id && id == node.id);
                if !same
                    || watcher
                        .watch(&node.path, RecursiveMode::NonRecursive)
                        .is_err()
                {
                    monitor.limited = true;
                    break;
                }
            }
        }
        // The Windows branch is a single recursive native watch. The state
        // variable is still consumed by the shared monitor setup above.
        let _ = state;
        monitor
    }

    pub fn changed(&self) -> bool {
        !self
            .pending
            .lock()
            .is_ok_and(|p| !p.full && p.paths.is_empty())
    }

    pub fn handoff(&self, index: &Index) -> Self {
        let next = Self::for_index(index);
        if self.changed()
            && let Ok(mut state) = next.pending.lock()
        {
            state.full = true;
        }
        next
    }

    /// Consume a batch once. A root replacement, missing events or an invalid
    /// directory subscription requires an independent full traversal.
    pub fn take(&self, index: &Index) -> Option<Vec<PathBuf>> {
        let batch = std::mem::take(&mut *self.pending.lock().ok()?);
        if self.watcher.is_none()
            || self.limited
            || batch.full
            || batch.paths.is_empty()
            || self.identity.as_ref()? != &smd_platform::fingerprint(&index.root).ok()?
            || self.identity.as_ref()?.0 != index.volume_id
        {
            return None;
        }
        for node in index.entries.iter().filter(|n| n.is_dir) {
            if smd_platform::fingerprint(&node.path).ok()? != (index.volume_id.clone(), node.id) {
                return None;
            }
        }
        Some(batch.paths.into_iter().collect())
    }

    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({
            "active": self.watcher.is_some(),
            "limited": self.limited,
            "changed": self.changed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, Flag};
    use std::sync::atomic::AtomicBool;
    use std::{fs, thread, time::Duration};

    #[test]
    fn nested_file_change_invalidates_the_index() {
        let dir = std::env::temp_dir().join(format!("smd-watch-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let sub = dir.join("child");
        fs::create_dir(&sub).unwrap();
        let file = sub.join("fixture");
        let index = smd_platform::index(&dir, 1, &AtomicBool::new(false)).unwrap();
        let monitor = Monitor::for_index(&index);
        assert!(monitor.watcher.is_some());
        assert!(!monitor.changed());
        fs::write(&file, b"x").unwrap();
        for _ in 0..100 {
            if monitor.changed() {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        let changed = monitor.changed();
        let dirty = monitor.take(&index);
        drop(monitor);
        fs::remove_file(&file).unwrap();
        fs::remove_dir(sub).unwrap();
        fs::remove_dir(dir).unwrap();
        assert!(changed);
        assert_eq!(dirty, Some(vec![file]));
    }

    #[test]
    fn writes_between_rebuild_and_watcher_handoff_force_a_fresh_generation() {
        let root = std::env::temp_dir().join(format!("smd-handoff-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let file = root.join("fixture");
        let flag = AtomicBool::new(false);
        let index = smd_platform::index(&root, 1, &flag).unwrap();
        let mut old = Monitor::for_index(&index);
        let write = |monitor: &Monitor, data: &[u8]| {
            fs::write(&file, data).unwrap();
            for _ in 0..100 {
                if monitor.changed() {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
            assert!(monitor.changed());
        };
        write(&old, b"first");
        let dirty = old.take(&index).unwrap();
        let patched = smd_platform::refresh::patch(&index, &dirty, 1, &flag).unwrap();
        assert_eq!(patched.summary.logical_bytes, 5);
        write(&old, b"after the scan");
        let next = old.handoff(&patched);
        assert!(next.changed());
        assert!(next.take(&patched).is_none());
        let fresh = smd_platform::index(&root, 1, &flag).unwrap();
        assert_eq!(fresh.summary.logical_bytes, 14);

        old.limited = true;
        assert!(old.take(&fresh).is_none());
        old.limited = false;
        old.identity = Some(("replaced".to_owned(), 1));
        old.pending.lock().unwrap().paths.insert(file.clone());
        assert!(old.take(&fresh).is_none());
        drop(old);
        drop(next);
        fs::remove_file(file).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn rename_needs_both_sides_and_deduplicates() {
        let root = std::env::temp_dir();
        let a = root.join("old");
        let b = root.join("new");
        let mut batch = Batch::default();
        let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(a.clone())
            .add_path(b.clone());
        batch.record(&root, None, Ok(event.clone()));
        batch.record(&root, None, Ok(event));
        assert!(!batch.full);
        assert_eq!(batch.paths, BTreeSet::from([a.clone(), b]));
        for mode in [
            RenameMode::From,
            RenameMode::To,
            RenameMode::Any,
            RenameMode::Both,
        ] {
            let mut batch = Batch::default();
            let event = Event::new(EventKind::Modify(ModifyKind::Name(mode))).add_path(a.clone());
            batch.record(&root, None, Ok(event));
            assert!(batch.full);
        }
    }

    #[test]
    fn rescan_missing_events_invalid_paths_and_overflow_require_full_scan() {
        let root = std::env::temp_dir();
        let added = || Event::new(EventKind::Create(CreateKind::File));
        for event in [
            Err(notify::Error::generic("disconnected")),
            Ok(added().set_flag(Flag::Rescan)),
            Ok(added().add_path(root.clone())),
            Ok(added().add_path(PathBuf::from("relative"))),
            Ok(added().add_path(root.join("../outside"))),
            Ok(added()),
        ] {
            let mut batch = Batch::default();
            batch.record(&root, None, event);
            assert!(batch.full);
        }
        let mut batch = Batch::default();
        for i in 0..MAX_EVENTS + 4 {
            batch.record(&root, None, Ok(added().add_path(root.join(i.to_string()))));
        }
        assert!(batch.full);
        assert_eq!(batch.paths.len(), MAX_EVENTS);
    }

    #[test]
    fn application_state_writes_do_not_trigger_refresh_loops() {
        let root = std::env::temp_dir();
        let state = root.join("separate-state");
        let mut batch = Batch::default();
        for path in [
            state.join("db-wal"),
            root.join(".local/state/smd-port/lock"),
        ] {
            let event = Event::new(EventKind::Create(CreateKind::File)).add_path(path);
            batch.record(&root, Some(&state), Ok(event));
        }
        assert!(!batch.full && batch.paths.is_empty());
        let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(state.join("test"))
            .add_path(root.join("test"));
        batch.record(&root, Some(&state), Ok(event));
        // A recursive native watch reports the state half too. Only the
        // non-state half becomes dirty; the batch does not need a full scan.
        assert!(!batch.full);
        assert_eq!(batch.paths, BTreeSet::from([root.join("test")]));
    }

    #[cfg(windows)]
    #[test]
    fn native_recursive_watch_observes_changes_beyond_the_directory_cap() {
        let root = std::env::temp_dir().join(format!("smd-watch-recursive-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        for i in 0..MAX_WATCHES + 14 {
            fs::create_dir(root.join(format!("dir-{i:03}"))).unwrap();
        }
        let file = root.join("dir-269/deep.bin");
        let index = smd_platform::index(&root, 1, &AtomicBool::new(false)).unwrap();
        let monitor = Monitor::for_index(&index);
        assert!(monitor.watcher.is_some());
        assert!(
            !monitor.limited,
            "native recursion must not hit the directory cap"
        );
        fs::write(&file, b"x").unwrap();
        for _ in 0..150 {
            if monitor.changed() {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        let changed = monitor.changed();
        let dirty = monitor.take(&index);
        drop(monitor);
        fs::remove_dir_all(&root).unwrap();
        assert!(changed);
        assert_eq!(dirty, Some(vec![file]));
    }
}
