use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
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
