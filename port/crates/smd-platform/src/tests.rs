use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct Fixture(pub(crate) PathBuf);

impl Fixture {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("smd-scan-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn root_is_excluded_and_must_be_an_existing_directory() {
    let f = Fixture::new();
    assert_eq!(scan(&f.0).unwrap(), Summary::default());
    let path = f.0.join("plain");
    assert!(scan(&path).is_err());
    fs::write(&path, b"abc").unwrap();
    assert!(scan(&path).is_err());
}

#[test]
fn counts_a_large_file_once_and_hard_links_by_name() {
    let f = Fixture::new();
    let folder = f.0.join("中文 目录");
    fs::create_dir(&folder).unwrap();
    let file = folder.join("large.bin");
    fs::write(&file, vec![7; 2 << 20]).unwrap();
    fs::write(f.0.join("small"), b"abc").unwrap();
    let before = scan(&f.0).unwrap();
    assert_eq!(before.errors, 0);
    assert_eq!(before.skipped, 0);
    assert_eq!(before.files, 2);
    assert_eq!(before.unique_files, 2);
    assert_eq!(before.directories, 1);
    assert_eq!(before.logical_bytes, (2 << 20) + 3);
    assert!(before.allocated_bytes > 0);
    fs::hard_link(&file, f.0.join("alias.bin")).unwrap();
    assert_eq!(
        scan(&f.0).unwrap(),
        Summary {
            files: 3,
            logical_bytes: (4 << 20) + 3,
            ..before
        }
    );
}

#[cfg(target_os = "linux")]
#[test]
fn procfs_cannot_be_used_as_the_scan_root() {
    assert_eq!(
        scan(Path::new("/proc")).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
}

#[cfg(target_os = "linux")]
#[test]
fn sparse_non_utf8_files_links_and_special_objects() {
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, fs::symlink, net::UnixListener};
    let f = Fixture::new();
    let sparse = f.0.join(OsStr::from_bytes(b"data-\xff"));
    fs::File::create(&sparse).unwrap().set_len(1 << 30).unwrap();
    let meta = fs::metadata(&sparse).unwrap();
    let _socket = UnixListener::bind(f.0.join("socket")).unwrap();
    symlink(&sparse, f.0.join("alias")).unwrap();
    let loop_dir = f.0.join("loop");
    symlink(&f.0, &loop_dir).unwrap();
    assert!(scan(&loop_dir).is_err());
    assert!(scan(&loop_dir.join(".")).is_err());
    assert_eq!(
        scan(&f.0).unwrap(),
        Summary {
            files: 1,
            unique_files: 1,
            logical_bytes: 1 << 30,
            allocated_bytes: meta.blocks() * 512,
            skipped: 3,
            ..Summary::default()
        }
    );
}

fn indexed(root: &Path, threads: usize) -> Index {
    index(root, threads, &AtomicBool::new(false)).unwrap()
}

fn find<'a>(index: &'a Index, name: &str) -> &'a Node {
    let path = index.root.join(name);
    index.entries.iter().find(|node| node.path == path).unwrap()
}

#[test]
fn every_ancestor_counts_each_file_once_within_its_subtree() {
    let f = Fixture::new();
    for dir in ["parent/a/deep", "parent/b", "peer"] {
        fs::create_dir_all(f.0.join(dir)).unwrap();
    }
    let file = f.0.join("parent/a/deep/file");
    fs::write(&file, vec![1; 16384]).unwrap();
    for name in ["parent/a/one", "parent/b/two", "peer/three"] {
        fs::hard_link(&file, f.0.join(name)).unwrap();
    }
    let tree = indexed(&f.0, 4);
    assert!(tree.root.is_absolute());
    assert_eq!(tree.entries.len(), 9);
    assert_eq!(tree.summary.directories, 5);
    assert_eq!(tree.summary.files, 4);
    assert_eq!(tree.summary.unique_files, 1);
    assert_eq!(tree.summary.logical_bytes, 65536);
    let leaf = find(&tree, "parent/a/deep/file");
    assert_eq!(leaf.links, 4);
    assert_eq!(leaf.id, find(&tree, "peer/three").id);
    assert_eq!(tree.summary.allocated_bytes, leaf.bytes);
    for dir in tree.entries.iter().filter(|n| n.is_dir) {
        assert_eq!(dir.bytes, leaf.bytes);
        assert!(!dir.incomplete);
        assert!(dir.modified >= leaf.modified);
    }
    assert_eq!(find(&tree, "parent").logical, 49152);
    assert_eq!(find(&tree, "parent/a").logical, 32768);
    assert_eq!(find(&tree, "parent/b").logical, 16384);
    assert!(read_prefix(&tree, leaf, 3).is_err());
}

#[test]
fn parallel_results_have_deterministic_order_and_totals() {
    let f = Fixture::new();
    for i in 0..24 {
        let dir = f.0.join(format!("group/{i}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file"), vec![1; i]).unwrap();
    }
    let serial = indexed(&f.0, 1);
    let parallel = indexed(&f.0, 8);
    assert_eq!(serial.entries, parallel.entries);
    assert_eq!(serial.summary, parallel.summary);
    assert_eq!(serial.volume_id, parallel.volume_id);
    assert_eq!(serial.volume_total, parallel.volume_total);
    assert!(serial.volume_total > 0);
    assert!(serial.volume_free <= serial.volume_total);
    assert!(volume_free(&f.0).unwrap() <= serial.volume_total);
    assert_eq!(serial.summary.logical_bytes, 276);
    assert!(serial.entries.windows(2).all(|w| w[0].path < w[1].path));
}

#[test]
fn cancelled_and_invalid_scans_are_never_published() {
    let f = Fixture::new();
    assert_eq!(
        index(&f.0, 4, &AtomicBool::new(true)).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        index(&f.0, 65, &AtomicBool::new(false)).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn progress_is_monotonic_and_finishes_with_the_exact_summary() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("a")).unwrap();
    fs::create_dir(f.0.join(".ssh")).unwrap();
    fs::write(f.0.join("a/example"), b"sample").unwrap();
    fs::hard_link(f.0.join("a/example"), f.0.join("alias")).unwrap();
    for threads in [1, 4] {
        let samples = std::cell::RefCell::new(Vec::new());
        let tree = index_with_progress(&f.0, threads, &AtomicBool::new(false), &|s| {
            samples.borrow_mut().push(*s)
        })
        .unwrap();
        let samples = samples.into_inner();
        assert!(samples.len() >= 2);
        assert_eq!(samples[0], Summary::default());
        assert_eq!(samples.last(), Some(&tree.summary));
        assert_eq!(tree.summary.files, 2);
        assert_eq!(tree.summary.unique_files, 1);
        assert_eq!(tree.summary.logical_bytes, 12);
        assert_eq!(tree.summary.skipped, 1);
        for pair in samples.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            assert!(b.files >= a.files && b.directories >= a.directories);
            assert!(b.allocated_bytes >= a.allocated_bytes && b.logical_bytes >= a.logical_bytes);
            assert!(b.errors >= a.errors && b.skipped >= a.skipped);
        }
    }
}

#[test]
fn a_large_flat_listing_streams_once_per_chunk_and_keeps_incomplete_markers() {
    let f = Fixture::new();
    let dir = f.0.join("flat");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join(".ssh")).unwrap();
    for i in 0..(2 * BATCH_SIZE + 7) {
        fs::write(dir.join(format!("entry-{i}")), b"x").unwrap();
    }
    let volume = native::open_root(&dir).unwrap();
    let job = Job {
        path: dir.clone(),
        expected: None,
    };
    let mut chunks = 0;
    let rest = read_batches(&volume, &job, &AtomicBool::new(false), None, |batch| {
        assert_eq!(batch.nodes.len() + batch.skipped as usize, BATCH_SIZE);
        chunks += 1;
        *batch = Listing::default();
        Ok(())
    })
    .unwrap();
    assert_eq!(chunks, 2);
    assert_eq!(rest.nodes.len() + rest.skipped as usize, 8);
    let tree = indexed(&f.0, 4);
    assert_eq!(tree.summary.files, (2 * BATCH_SIZE + 7) as u64);
    assert_eq!(tree.summary.files, tree.summary.unique_files);
    assert_eq!(tree.summary.logical_bytes, tree.summary.files);
    assert_eq!(tree.summary.skipped, 1);
    assert!(find(&tree, "flat").incomplete);
}

#[test]
fn progress_can_cancel_before_work_or_before_publication() {
    let f = Fixture::new();
    fs::write(f.0.join("keep"), b"preserved").unwrap();
    for immediately in [true, false] {
        let cancel = AtomicBool::new(false);
        let result = index_with_progress(&f.0, 2, &cancel, &|s| {
            if immediately || s.files > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
    assert_eq!(fs::read(f.0.join("keep")).unwrap(), b"preserved");
}

#[test]
fn a_recycled_subtree_cannot_be_selected_as_a_scan_root() {
    let f = Fixture::new();
    let bin = f.0.join(".local/share/Trash/files");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("item"), b"do not open").unwrap();
    let tree = indexed(&f.0, 2);
    assert_eq!(tree.summary.files, 0);
    assert_eq!(tree.summary.skipped, 1);
    assert_eq!(
        scan(&bin).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(fingerprint(&bin.join("item")).is_err());
}

#[test]
fn current_fingerprints_match_the_snapshot_and_detect_same_name_reuse() {
    let f = Fixture::new();
    let folder = f.0.join("folder");
    let file = folder.join("data");
    fs::create_dir(&folder).unwrap();
    fs::write(&file, b"abc").unwrap();
    let snapshot = indexed(&f.0, 2);
    for node in &snapshot.entries {
        assert_eq!(
            fingerprint(&node.path).unwrap(),
            (snapshot.volume_id.clone(), node.id)
        );
    }
    let old = fingerprint(&file).unwrap();
    fs::rename(&file, folder.join("previous")).unwrap();
    fs::write(&file, b"abc").unwrap();
    assert_ne!(fingerprint(&file).unwrap(), old);
    assert!(fingerprint(&f.0.join(".ssh")).is_err());
    assert!(fingerprint(&f.0.join("missing")).is_err());
}

#[test]
fn sensitive_subtrees_are_skipped_and_never_appear_complete() {
    let f = Fixture::new();
    for sub in [".ssh", ".gnupg", ".dsh", "OneDrive", ".Trash-1000"] {
        let dir = f.0.join("project/src").join(sub);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("opaque"), b"x").unwrap();
        assert_eq!(
            scan(&dir).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
    fs::create_dir(f.0.join("project/.git")).unwrap();
    let tree = indexed(&f.0, 2);
    assert_eq!(tree.summary.skipped, 5);
    assert_eq!(tree.summary.errors, 0);
    assert_eq!(tree.summary.files, 0);
    assert!(find(&tree, "project/src").incomplete);
    assert!(find(&tree, "project").incomplete);
    assert!(!find(&tree, "project/.git").incomplete);
}

#[test]
fn header_reads_are_bounded_and_reject_replacements_and_new_hard_links() {
    let f = Fixture::new();
    let file = f.0.join("dir/data");
    fs::create_dir(f.0.join("dir")).unwrap();
    fs::write(&file, b"abcdefgh").unwrap();
    let tree = indexed(&f.0, 1);
    let node = find(&tree, "dir/data");
    assert_eq!(read_prefix(&tree, node, 3).unwrap(), b"abc");
    assert_eq!(read_prefix(&tree, node, 30).unwrap(), b"abcdefgh");
    assert!(read_prefix(&tree, node, usize::MAX).is_err());
    assert!(read_prefix(&tree, find(&tree, "dir"), 3).is_err());
    let mut wrong = tree.clone();
    wrong.volume_id.push('!');
    assert!(read_prefix(&wrong, node, 3).is_err());
    let mut forged = node.clone();
    forged.path = f.0.join("../elsewhere");
    assert!(read_prefix(&tree, &forged, 3).is_err());
    fs::hard_link(&file, f.0.join("alias")).unwrap();
    assert!(read_prefix(&tree, node, 3).is_err());
    fs::rename(&file, f.0.join("previous")).unwrap();
    fs::write(&file, b"12345678").unwrap();
    assert!(read_prefix(&tree, node, 3).is_err());
}

#[test]
fn deep_unicode_tree_retains_long_paths_and_subtree_totals() {
    let f = Fixture::new();
    let mut path = f.0.clone();
    for _ in 0..25 {
        path.push("long folder 名称");
    }
    fs::create_dir_all(&path).unwrap();
    let file = path.join("文档");
    fs::write(&file, b"xyz").unwrap();
    let tree = indexed(&f.0, 3);
    assert_eq!(tree.summary.errors, 0);
    assert_eq!(tree.summary.directories, 25);
    assert_eq!(tree.entries.len(), 26);
    assert!(tree.entries.iter().all(|e| e.logical == 3));
    let node = tree.entries.iter().find(|e| e.path == file).unwrap();
    assert_eq!(read_prefix(&tree, node, 2).unwrap(), b"xy");
}

#[cfg(target_os = "linux")]
#[test]
fn symlink_substitution_after_index_cannot_redirect_reads() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::create_dir(f.0.join("dir")).unwrap();
    fs::write(f.0.join("dir/a"), b"before").unwrap();
    let tree = indexed(&f.0, 1);
    fs::rename(f.0.join("dir"), f.0.join("moved")).unwrap();
    symlink(f.0.join("moved"), f.0.join("dir")).unwrap();
    assert!(read_prefix(&tree, find(&tree, "dir/a"), 2).is_err());
    assert!(fingerprint(&f.0.join("dir")).is_err());
    assert!(fingerprint(&f.0.join("dir/a")).is_err());
}
