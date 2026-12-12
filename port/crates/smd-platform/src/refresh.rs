//! Rebuild changed subtrees from a complete batch of file-system events.
//! Only directory listings touch disk. The merge and the global hard-link
//! accounting operate on the in-memory rows of the two generations.

use super::{Job, Listing, check, fingerprint, index, list, native, private_name, roll_up};
use smd_core::{Counter, Index, Node};
use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::thread;

const MAX_EVENTS: usize = 1024;

/// Supply both sides of a rename. An empty batch requests a full scan: pass
/// it on lost events, a stopped watcher, a changed root, or incomplete coverage.
/// The watcher must compare its original root fingerprint before submitting
/// events; Index itself only stores the identity of the volume and children.
/// Never authorize a cleanup from event data.
pub fn patch(
    prior: &Index,
    dirty: &[PathBuf],
    threads: usize,
    cancel: &AtomicBool,
) -> io::Result<Index> {
    check(cancel)?;
    if threads > 64 || !prior.root.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if prior.root.iter().any(private_name)
        || prior
            .root
            .ancestors()
            .any(|p| p.ends_with(".local/share/Trash"))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    match attempt(prior, dirty, threads, cancel) {
        Ok(Some((tree, _))) => Ok(tree),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
        _ => index(&prior.root, threads, cancel),
    }
}

fn find<'a>(rows: &'a [Node], path: &Path) -> Option<&'a Node> {
    rows.binary_search_by(|entry| entry.path.as_path().cmp(path))
        .ok()
        .map(|i| &rows[i])
}

#[derive(Default)]
struct Plan {
    // Relist each ancestor to recover its own mtime and direct children.
    ancestors: HashSet<PathBuf>,
    // Revisit every descendant only below dirty or replaced directories.
    recursive: HashSet<PathBuf>,
}

impl Plan {
    fn relist(&mut self, root: &Path, path: &Path) {
        for ancestor in path.ancestors().take_while(|p| *p != root) {
            if !self.ancestors.insert(ancestor.to_owned()) {
                break;
            }
        }
    }

    fn from_batch(prior: &Index, dirty: &[PathBuf], state: Option<&Path>) -> Option<Self> {
        if dirty.is_empty()
            || dirty.len() > MAX_EVENTS
            || prior.summary.errors != 0
            || prior.summary.skipped != 0
            || prior.entries.iter().any(|n| n.incomplete)
            || state.is_some_and(|p| prior.root.starts_with(p) || find(&prior.entries, p).is_some())
        {
            return None;
        }
        let mut plan = Plan::default();
        for path in dirty {
            let rel = if path.is_absolute() {
                path.strip_prefix(&prior.root).ok()?
            } else {
                path
            };
            if rel.as_os_str().is_empty()
                || rel.components().any(|c| !matches!(c, Component::Normal(_)))
                || rel.iter().any(private_name)
            {
                return None;
            }
            let absolute = prior.root.join(rel);
            if absolute
                .ancestors()
                .any(|p| p.ends_with(".local/share/Trash"))
                || state.is_some_and(|p| absolute.starts_with(p))
            {
                return None;
            }
            // A watcher can name a file, an already removed directory, or a
            // deep child of a new directory that did not exist at scan time.
            if let Some(dir) = absolute
                .ancestors()
                .take_while(|p| *p != prior.root)
                .find(|p| find(&prior.entries, p).is_some_and(|n| n.is_dir))
            {
                plan.relist(&prior.root, dir);
                plan.recursive.insert(dir.to_owned());
            }
        }
        Some(plan)
    }
}

struct Task {
    job: Job,
    recursive: bool,
}

fn listings(
    tasks: &[Task],
    volume: &native::Volume,
    threads: usize,
    state: Option<&Path>,
    cancel: &AtomicBool,
) -> io::Result<Vec<Listing>> {
    let read = |chunk: &[Task]| -> io::Result<Vec<Listing>> {
        chunk
            .iter()
            .map(|task| {
                check(cancel)?;
                list(volume, &task.job, cancel, state)
            })
            .collect()
    };
    if tasks.len() == 1 || threads == 1 {
        return read(tasks);
    }
    thread::scope(|scope| {
        let mut handles = vec![];
        for chunk in tasks.chunks(tasks.len().div_ceil(threads)) {
            handles.push(thread::Builder::new().spawn_scoped(scope, move || read(chunk))?);
        }
        let mut batch = Vec::with_capacity(tasks.len());
        for handle in handles {
            batch.extend(
                handle
                    .join()
                    .map_err(|_| io::Error::other("refresh worker stopped"))??,
            );
        }
        Ok(batch)
    })
}

fn merge(
    prior: &Index,
    volume: &native::Volume,
    plan: &Plan,
    threads: usize,
    state: Option<&Path>,
    cancel: &AtomicBool,
) -> io::Result<Option<(Vec<Node>, usize)>> {
    let mut entries = Vec::with_capacity(prior.entries.len());
    let mut stack = vec![Task {
        job: Job {
            path: prior.root.clone(),
            expected: None,
        },
        recursive: false,
    }];
    let mut visited = 0;
    while !stack.is_empty() {
        check(cancel)?;
        let batch = stack.split_off(stack.len().saturating_sub(threads * 16));
        let results = listings(&batch, volume, threads, state, cancel)?;
        for (task, listing) in batch.into_iter().zip(results) {
            visited += 1;
            // A summary has no per-folder count of omitted entries. Never
            // transfer global skip/error counts between partial snapshots.
            if listing.skipped != 0 || listing.errors != 0 {
                return Ok(None);
            }
            for node in listing.nodes {
                check(cancel)?;
                if node.is_dir {
                    let old = find(&prior.entries, &node.path)
                        .filter(|old| old.is_dir && old.id == node.id);
                    let recurse = task.recursive
                        || plan.recursive.contains(&node.path)
                        || old.is_none_or(|old| {
                            old.links != node.links || old.modified < node.modified
                        });
                    if !recurse && !plan.ancestors.contains(&node.path) {
                        // The verified, unmodified directory's entire native
                        // path range is contiguous. Copy it without a disk walk.
                        let start = prior.entries.partition_point(|n| n.path < node.path);
                        for kept in prior.entries[start..]
                            .iter()
                            .take_while(|n| n.path.starts_with(&node.path))
                        {
                            check(cancel)?;
                            entries.push(kept.clone());
                        }
                        continue;
                    }
                    stack.push(Task {
                        job: Job {
                            path: node.path.clone(),
                            expected: Some((entries.len(), node.id)),
                        },
                        recursive: recurse,
                    });
                }
                entries.push(node);
            }
        }
    }
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(Some((entries, visited)))
}

/// A single write can change multiple names in unrelated branches, although
/// only one name was reported. Deleting one name changes the other link counts.
fn expand_aliases(
    prior: &Index,
    new: &[Node],
    plan: &mut Plan,
    cancel: &AtomicBool,
) -> io::Result<bool> {
    let mut touched = HashSet::new();
    for (rows, others) in [
        (prior.entries.as_slice(), new),
        (new, prior.entries.as_slice()),
    ] {
        for n in rows.iter().filter(|n| !n.is_dir && n.links > 1) {
            check(cancel)?;
            if find(others, &n.path) != Some(n) {
                touched.insert(n.id);
            }
        }
    }
    if touched.is_empty() {
        return Ok(false);
    }
    let before = plan.ancestors.len();
    for old in &prior.entries {
        check(cancel)?;
        if !old.is_dir
            && touched.contains(&old.id)
            && let Some(p) = old.path.parent()
        {
            plan.relist(&prior.root, p);
        }
    }
    Ok(plan.ancestors.len() != before)
}

fn account(
    root: &Path,
    entries: &mut [Node],
    cancel: &AtomicBool,
) -> io::Result<Option<smd_core::Summary>> {
    let mut parents = Vec::with_capacity(entries.len());
    let mut stack = Vec::<usize>::new();
    let mut totals = Counter::default();
    for i in 0..entries.len() {
        check(cancel)?;
        if i > 0 && entries[i - 1].path >= entries[i].path {
            return Ok(None);
        }
        let Some(parent) = entries[i].path.parent() else {
            return Ok(None);
        };
        while stack.last().is_some_and(|p| entries[*p].path != parent) {
            stack.pop();
        }
        if stack.is_empty() && parent != root {
            return Ok(None);
        }
        parents.push(stack.last().copied());
        let n = &mut entries[i];
        if n.is_dir {
            // A carried directory already includes children. Reset its byte
            // sums. Its maximum mtime can be retained because it was untouched.
            n.bytes = 0;
            n.logical = 0;
            totals.summary.directories += 1;
            stack.push(i);
        } else {
            totals.record_file(n.id, n.logical, n.bytes);
        }
    }
    roll_up(entries, &parents, cancel)?;
    Ok(Some(totals.summary))
}

fn attempt(
    prior: &Index,
    dirty: &[PathBuf],
    threads: usize,
    cancel: &AtomicBool,
) -> io::Result<Option<(Index, usize)>> {
    check(cancel)?;
    let threads = if threads == 0 {
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8)
    } else {
        threads
    };
    let state = std::env::var_os("SMD_HOME").and_then(|p| std::path::absolute(p).ok());
    let Some(mut plan) = Plan::from_batch(prior, dirty, state.as_deref()) else {
        return Ok(None);
    };
    let volume = native::open_root(&prior.root)?;
    let root_id = volume.root_id()?;
    if volume.space()?.id != prior.volume_id {
        return Ok(None);
    }
    let mut visited = 0;
    // At most one additional pass to include newly discovered aliases.
    for pass in 0..=1 {
        if plan.ancestors.len() > MAX_EVENTS {
            return Ok(None);
        }
        let Some((mut entries, count)) =
            merge(prior, &volume, &plan, threads, state.as_deref(), cancel)?
        else {
            return Ok(None);
        };
        visited += count;
        if expand_aliases(prior, &entries, &mut plan, cancel)? {
            if pass == 1 {
                return Ok(None);
            }
            continue;
        }
        let Some(summary) = account(&prior.root, &mut entries, cancel)? else {
            return Ok(None);
        };
        let space = volume.space()?;
        let (current, id) = fingerprint(&prior.root)?;
        if current != prior.volume_id || id != root_id {
            return Ok(None);
        }
        check(cancel)?;
        return Ok(Some((
            Index {
                root: prior.root.clone(),
                summary,
                entries,
                volume_total: space.total,
                volume_free: space.free,
                volume_id: space.id,
            },
            visited,
        )));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn baseline(path: &Path) -> Index {
        index(path, 1, &AtomicBool::new(false)).unwrap()
    }

    fn matches_disk(tree: &Index) {
        let reference = baseline(&tree.root);
        assert_eq!(tree.volume_id, reference.volume_id);
        assert_eq!(tree.volume_total, reference.volume_total);
        // Free space is sampled per run, and other processes can write to the disk.
        assert!(tree.volume_free <= tree.volume_total);
        assert_eq!(tree.summary, reference.summary);
        assert_eq!(tree.entries.len(), reference.entries.len());
        for (actual, want) in tree.entries.iter().zip(reference.entries) {
            assert_eq!(actual, &want, "different row for {:?}", want.path);
        }
    }

    fn incremental(old: &Index, changed: &[PathBuf]) -> (Index, usize) {
        let (tree, visited) = attempt(old, changed, 4, &AtomicBool::new(false))
            .unwrap()
            .expect("must use incremental path");
        matches_disk(&tree);
        (tree, visited)
    }

    fn write(root: &Path, relative: &str, extent: usize) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7; extent]).unwrap();
    }

    #[test]
    fn seeded_mutations_match_full_rescans_after_every_batch() {
        let f = Fixture::new();
        let root = f.0.join("workspace");
        let names: Vec<_> = (0..36)
            .map(|n| root.join(format!("group-{}/深层/item-{n}", n % 6)))
            .collect();
        for path in &names {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let mut prior = baseline(&root);
        let mut seed = 0x5a17_2042u64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 32) as usize
        };
        let mut counts = [0; 4];
        for round in 0..80 {
            let mut dirty = vec![];
            for _ in 0..5 {
                let src = &names[next() % names.len()];
                let dst = &names[next() % names.len()];
                let op = next() % 4;
                if !src.exists() || op == 0 {
                    fs::write(src, vec![round; next() % 8192 + 1]).unwrap();
                    counts[0] += 1;
                } else if op == 1 {
                    // Only synthetic names created by this test, below Fixture's private root.
                    fs::remove_file(src).unwrap();
                    counts[1] += 1;
                } else if !dst.exists() {
                    if op == 2 {
                        fs::hard_link(src, dst).unwrap()
                    } else {
                        fs::rename(src, dst).unwrap()
                    }
                    counts[op] += 1;
                    dirty.push(dst.clone());
                }
                dirty.push(src.clone());
            }
            dirty.reverse();
            prior = patch(&prior, &dirty, next() % 8 + 1, &AtomicBool::new(false)).unwrap();
            matches_disk(&prior);
        }
        assert!(counts.iter().all(|n| *n > 0));
    }

    #[test]
    fn patched_tree_matches_fresh_scan_after_add_remove_move_and_replace() {
        let f = Fixture::new();
        let root = f.0.join("tree");
        for p in [
            "keep/sub/leaf",
            "a/big",
            "dropped/deep/f",
            "move/leaf",
            "replace/old",
            "中文 目录/e\u{301}",
        ] {
            write(&root, p, 2048);
        }
        let old = baseline(&root);
        fs::rename(root.join("dropped"), f.0.join("removed")).unwrap();
        fs::rename(root.join("move"), root.join("moved")).unwrap();
        fs::rename(root.join("replace"), f.0.join("replaced")).unwrap();
        fs::rename(root.join("a/big"), f.0.join("previous")).unwrap();
        write(&root, "a/larger.bin", 2 << 20);
        write(&root, "fresh/new/lib/f", 8192);
        write(&root, "replace/new", 10000);
        write(&root, "中文 目录/e\u{301}", 12345);
        let changed = [
            "dropped/deep/f",
            "move",
            "moved",
            "replace/old",
            "a/big",
            "fresh/new/lib/f",
            "中文 目录/e\u{301}",
        ]
        .map(|p| root.join(p));
        let (tree, _) = incremental(&old, &changed);
        assert!(find(&tree.entries, &root.join("dropped")).is_none());
        assert!(find(&tree.entries, &root.join("replace/old")).is_none());
        assert_eq!(
            find(&tree.entries, &root.join("replace/new"))
                .unwrap()
                .logical,
            10000
        );
    }

    #[test]
    fn a_patched_snapshot_accepts_later_generations_without_retaining_stale_nodes() {
        let f = Fixture::new();
        let root = f.0.join("tree");
        write(&root, "keep/file", 64);
        let mut previous = baseline(&root);
        for i in 0..8 {
            let rel = format!("group-{i}/child/file");
            write(&root, &rel, i + 1);
            let mut changes = vec![PathBuf::from(&rel)];
            if i > 0 {
                let folder = format!("group-{}", i - 1);
                fs::rename(root.join(&folder), f.0.join(&folder)).unwrap();
                changes.push(folder.into());
            }
            previous = incremental(&previous, &changes).0;
            assert_eq!(previous.summary.files, 2);
            assert_eq!(previous.summary.logical_bytes, 65 + i as u64);
        }
    }

    #[test]
    fn coalesced_nested_events_do_not_walk_the_rest_of_a_dependency_tree() {
        let f = Fixture::new();
        for i in 0..32 {
            write(&f.0, &format!("project/node_modules/p{i}/entry"), 8192);
        }
        write(&f.0, "unrelated/sub/sub/leaf", 16);
        let old = baseline(&f.0);
        let path = f.0.join("project/node_modules/p4/entry");
        fs::write(&path, b"shorter").unwrap();
        let (tree, visited) = incremental(&old, &vec![path; 100]);
        assert_eq!(visited, 4, "only root, project, dependencies, and p4");
        assert!(visited < tree.summary.directories as usize);
        assert_eq!(
            find(&tree.entries, &f.0.join("project")).unwrap().logical,
            31 * 8192 + 7
        );
    }

    #[test]
    fn hard_link_peers_outside_the_dirty_directory_are_recounted() {
        let f = Fixture::new();
        write(&f.0, "project/left/a", 8192);
        write(&f.0, "project/right/other", 2000);
        let a = f.0.join("project/left/a");
        let b = f.0.join("project/right/b");
        let initial = baseline(&f.0);
        fs::hard_link(&a, &b).unwrap();
        let (linked, _) = incremental(&initial, std::slice::from_ref(&b));
        assert_eq!(find(&linked.entries, &a).unwrap().links, 2);
        fs::write(&a, vec![8; 100_000]).unwrap();
        let (updated, _) = incremental(&linked, std::slice::from_ref(&a));
        assert_eq!(find(&updated.entries, &b).unwrap().logical, 100_000);
        fs::remove_file(&b).unwrap();
        let (unlinked, _) = incremental(&updated, &[b]);
        assert_eq!(find(&unlinked.entries, &a).unwrap().links, 1);
    }

    #[test]
    fn removed_newest_file_can_lower_ancestor_mtime() {
        let f = Fixture::new();
        let root = f.0.join("tree");
        write(&root, "top/sub/old", 1);
        write(&root, "top/sub/future", 1);
        let future = root.join("top/sub/future");
        fs::File::options()
            .write(true)
            .open(&future)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(86400))
            .unwrap();
        let old = baseline(&root);
        fs::rename(&future, f.0.join("moved")).unwrap();
        let (current, _) = incremental(&old, &[future]);
        let ancestor = root.join("top");
        assert!(
            find(&current.entries, &ancestor).unwrap().modified
                < find(&old.entries, &ancestor).unwrap().modified
        );
    }

    #[test]
    fn incomplete_privacy_and_coverage_gaps_force_a_safe_rebuild() {
        let f = Fixture::new();
        let root = f.0.join("tree");
        write(&root, "a/f", 12);
        let prior = baseline(&root);
        write(&root, "a/.ssh/hidden", 8192);
        write(&root, "other/deep/new", 2048);
        let running = AtomicBool::new(false);
        for batch in [
            vec![],
            vec![root.clone()],
            vec![root.join("a/.ssh/hidden")],
            vec![root.join("a/f"); MAX_EVENTS + 1],
            vec![f.0.join("other")],
            vec![PathBuf::from("../outside")],
            vec![PathBuf::from("a/f")],
        ] {
            assert!(attempt(&prior, &batch, 2, &running).unwrap().is_none());
            let tree = patch(&prior, &batch, 2, &running).unwrap();
            matches_disk(&tree);
            assert_eq!(tree.summary.skipped, 1);
            assert!(find(&tree.entries, &root.join("a/.ssh")).is_none());
            assert!(
                attempt(&tree, &[root.join("other")], 2, &running)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn wrong_volume_and_cancellation_do_not_publish_a_partial_tree() {
        let f = Fixture::new();
        write(&f.0, "a/one", 1);
        let mut prior = baseline(&f.0);
        prior.volume_id.push('!');
        let dirty = [f.0.join("a/one")];
        assert!(
            attempt(&prior, &dirty, 1, &AtomicBool::new(false))
                .unwrap()
                .is_none()
        );
        matches_disk(&patch(&prior, &dirty, 1, &AtomicBool::new(false)).unwrap());
        assert_eq!(
            patch(&prior, &dirty, 4, &AtomicBool::new(true))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn replaced_root_discards_stale_subtrees_and_restores_skip_counts() {
        let f = Fixture::new();
        let root = f.0.join("root");
        write(&root, "tree/before", 123);
        let previous = baseline(&root);
        fs::rename(&root, f.0.join("detached")).unwrap();
        write(&root, "tree/after", 321);
        write(&root, "tree/.gnupg/hidden", 123);
        let refreshed = patch(
            &previous,
            std::slice::from_ref(&root),
            3,
            &AtomicBool::new(false),
        )
        .unwrap();
        matches_disk(&refreshed);
        assert!(find(&refreshed.entries, &root.join("tree/before")).is_none());
        assert_eq!(refreshed.summary.logical_bytes, 321);
        assert_eq!(refreshed.summary.skipped, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn redirected_directory_is_never_read_during_refresh() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let root = f.0.join("tree");
        write(&root, "a/file", 2);
        write(&f.0, "outside/file", 8192);
        let prior = baseline(&root);
        fs::rename(root.join("a"), f.0.join("moved")).unwrap();
        symlink(f.0.join("outside"), root.join("a")).unwrap();
        let tree = patch(&prior, &[root.join("a/file")], 2, &AtomicBool::new(false)).unwrap();
        matches_disk(&tree);
        assert_eq!(tree.summary.skipped, 1);
        assert_eq!(tree.summary.files, 0);
    }
}
