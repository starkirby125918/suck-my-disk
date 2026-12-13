//! Linux-only proof of the exact file and metadata pair placed in the Trash.
//! The journal and .trashinfo must agree. We never take a trash path from
//! the database, create a directory on restore, or replace an existing name.
use super::{
    Bin, Trash, Volume, denied, destination, encode, home_data, open, open_root, sync_dir,
};
use crate::{RecycleReceipt, RestoreStatus};
use sha2::{Digest, Sha256};
use smd_core::Node;
use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

type Checkpoint<'a> = &'a dyn Fn() -> io::Result<()>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    ino: u64,
    len: u64,
    ctime: i64,
    nsec: i64,
    mode: u32,
}

impl Identity {
    fn of(file: &File, uid: u32, device: u64) -> io::Result<Self> {
        let m = file.metadata()?;
        if m.dev() != device
            || m.uid() != uid
            || m.ino() == 0
            || !(m.is_dir() || (m.is_file() && m.nlink() == 1))
        {
            return Err(denied());
        }
        Ok(Self {
            ino: m.ino(),
            len: m.len(),
            ctime: m.ctime(),
            nsec: m.ctime_nsec(),
            mode: m.mode(),
        })
    }
    fn update(&self, h: &mut Sha256) {
        h.update(self.ino.to_le_bytes());
        h.update(self.len.to_le_bytes());
        h.update(self.ctime.to_le_bytes());
        h.update(self.nsec.to_le_bytes());
        h.update(self.mode.to_le_bytes());
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreProof {
    root: PathBuf,
    volume: String,
    root_id: u64,
    parent_id: u64,
    bin: Bin,
    files_id: u64,
    info_id: u64,
    basename: String,
    payload: Identity,
    metadata: Identity,
    digest: String,
}

fn read_handle(file: &File) -> io::Result<File> {
    // The verified O_PATH handle pins the object. Never reopen an untrusted
    // filename or follow a symlink selected by a trash record.
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOATIME)
        .open(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn counted(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

// Hash only data extents so a multi-terabyte sparse file cannot turn into
// multi-terabyte reads. A different extent layout fails closed.
fn hash_data(
    file: &File,
    len: u64,
    h: &mut Sha256,
    buf: &mut [u8],
    check: Checkpoint<'_>,
) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let seek = |offset: i64, kind| {
        // SAFETY: a live, private read descriptor with a checked file offset.
        let pos = unsafe { libc::lseek(file.as_raw_fd(), offset, kind) };
        if pos < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pos)
        }
    };
    let len = i64::try_from(len).map_err(|_| denied())?;
    let mut at = 0;
    while at < len {
        check()?;
        let start = match seek(at, libc::SEEK_DATA) {
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => break,
            other => other?,
        };
        let end = seek(start, libc::SEEK_HOLE)?;
        if start < at || end <= start || end > len {
            return Err(denied());
        }
        h.update(start.to_le_bytes());
        h.update(end.to_le_bytes());
        at = start;
        while at < end {
            check()?;
            let count = (end - at).min(buf.len() as i64) as usize;
            file.read_exact_at(&mut buf[..count], at as u64)?;
            h.update(&buf[..count]);
            at += count as i64;
        }
    }
    h.update((-1i64).to_le_bytes());
    Ok(())
}

fn hash_tree(
    file: &File,
    uid: u32,
    device: u64,
    h: &mut Sha256,
    buf: &mut [u8],
    depth: u16,
    check: Checkpoint<'_>,
) -> io::Result<()> {
    check()?;
    // Bound stack and descriptor use. Larger depths fall back to manual restore.
    if depth > 128 {
        return Err(denied());
    }
    let before = Identity::of(file, uid, device)?;
    before.update(h);
    if file.metadata()?.is_file() {
        hash_data(&read_handle(file)?, before.len, h, buf, check)?;
    } else {
        let mut names = fs::read_dir(format!("/proc/self/fd/{}", file.as_raw_fd()))?
            .map(|e| {
                check()?;
                e.map(|entry| entry.file_name())
            })
            .collect::<io::Result<Vec<_>>>()?;
        check()?;
        names.sort_unstable();
        h.update((names.len() as u64).to_le_bytes());
        for name in names {
            check()?;
            if crate::private_name(&name) || name.eq_ignore_ascii_case(".git") {
                return Err(denied());
            }
            counted(h, name.as_bytes());
            let child = open(file.as_raw_fd(), &name, false)?;
            hash_tree(&child, uid, device, h, buf, depth + 1, check)?;
        }
    }
    if before != Identity::of(file, uid, device)? {
        return Err(denied());
    }
    Ok(())
}

fn seal(
    proof: &RestoreProof,
    payload: &File,
    record: &[u8],
    uid: u32,
    device: u64,
    check: Checkpoint<'_>,
) -> io::Result<String> {
    let mut h = Sha256::new();
    h.update(b"smd-restore-v1");
    counted(&mut h, proof.root.as_os_str().as_bytes());
    counted(&mut h, proof.volume.as_bytes());
    counted(&mut h, proof.basename.as_bytes());
    counted(&mut h, record);
    for id in [
        proof.root_id,
        proof.parent_id,
        proof.files_id,
        proof.info_id,
        proof.metadata.ino,
    ] {
        h.update(id.to_le_bytes());
    }
    hash_tree(
        payload,
        uid,
        device,
        &mut h,
        &mut vec![0; 128 * 1024],
        0,
        check,
    )?;
    check()?;
    let mut result = String::with_capacity(64);
    for byte in h.finalize() {
        use std::fmt::Write;
        write!(&mut result, "{byte:02x}").expect("write to string");
    }
    Ok(result)
}

pub(super) fn capture(
    volume: &Volume,
    parent: &File,
    node: &Node,
    location: &Trash,
    target: &str,
    mut info: &File,
    moved: &File,
) -> io::Result<RecycleReceipt> {
    let uid = parent.metadata()?.uid();
    let device = volume.device;
    let original = node.path.clone();
    if original
        .to_str()
        .is_none_or(|s| s.chars().any(char::is_control))
        || volume.root.to_str().is_none()
    {
        return Err(denied());
    }
    let mut proof = RestoreProof {
        root: volume.root.clone(),
        volume: volume.space()?.id,
        root_id: volume.handle.metadata()?.ino(),
        parent_id: parent.metadata()?.ino(),
        bin: location.bin,
        files_id: location.files.metadata()?.ino(),
        info_id: location.info.metadata()?.ino(),
        basename: target.to_owned(),
        payload: Identity::of(moved, uid, device)?,
        metadata: Identity::of(info, uid, device)?,
        digest: String::new(),
    };
    let mut record = Vec::new();
    read_handle(info)?.take(65537).read_to_end(&mut record)?;
    if record.len() > 65536 || proof.metadata.len != record.len() as u64 {
        return Err(denied());
    }
    // Recycling has already committed. Complete its receipt even on cancellation.
    proof.digest = seal(&proof, moved, &record, uid, device, &|| Ok(()))?;
    if proof.metadata != Identity::of(info, uid, device)?
        || proof.payload != Identity::of(moved, uid, device)?
    {
        return Err(denied());
    }
    // Freedesktop Trash §6 permits additional lines. This binds the journal
    // to this exact entry without changing the original Path or DeletionDate.
    writeln!(info, "X-SuckMyDisk-SHA256={}", proof.digest)?;
    info.sync_all()?;
    proof.metadata = Identity::of(info, uid, device)?;
    Ok(RecycleReceipt { original, proof })
}

fn record_bytes(info: &File, location: &Trash, proof: &RestoreProof) -> io::Result<Vec<u8>> {
    if proof.metadata.len > 65700
        || proof.metadata.mode & 0o777 != 0o600
        || !info.metadata()?.is_file()
    {
        return Err(denied());
    }
    let mut actual = String::new();
    read_handle(info)?
        .take(proof.metadata.len + 1)
        .read_to_string(&mut actual)?;
    let head = format!(
        "[Trash Info]\nPath={}\nDeletionDate=",
        encode(&location.original)
    );
    let tail = format!("X-SuckMyDisk-SHA256={}\n", proof.digest);
    let record = actual.strip_suffix(&tail).ok_or_else(denied)?;
    let date = record
        .strip_prefix(&head)
        .and_then(|r| r.strip_suffix('\n'))
        .ok_or_else(denied)?;
    if date.len() != 19
        || date.bytes().enumerate().any(|(i, b)| match i {
            4 | 7 => b != b'-',
            10 => b != b'T',
            13 | 16 => b != b':',
            _ => !b.is_ascii_digit(),
        })
    {
        return Err(denied());
    }
    Ok(record.as_bytes().to_vec())
}

fn leaf(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.len() > 255 {
        return Err(denied());
    }
    Ok(CString::new(name)?)
}

fn reopen(dir: &File, name: &CStr) -> io::Result<File> {
    open(dir.as_raw_fd(), OsStr::from_bytes(name.to_bytes()), false)
}

fn check_absent(dir: &File, name: &CStr) -> io::Result<()> {
    match reopen(dir, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Original path exists / 原位置已有文件",
        )),
    }
}

fn restore_in(
    data: &Path,
    root: &Path,
    receipt: &RecycleReceipt,
    execute: bool,
    check: Checkpoint<'_>,
    sync: impl Fn(&File) -> io::Result<()>,
) -> io::Result<RestoreStatus> {
    check()?;
    let p = &receipt.proof;
    let original = &receipt.original;
    let root = std::path::absolute(root)?;
    if root != p.root
        || !original.starts_with(&root)
        || original == &root
        || original.components().any(|c| c == Component::ParentDir)
        || original
            .iter()
            .any(|s| crate::private_name(s) || s.eq_ignore_ascii_case(".git"))
        || original.ancestors().any(crate::is_trash)
        || original
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
        || p.digest.len() != 64
        || !p.digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(denied());
    }
    let dest = leaf(
        original
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(denied)?,
    )?;
    let source = leaf(&p.basename)?;
    let info_name = leaf(&format!("{}.trashinfo", p.basename))?;
    // SAFETY: geteuid takes no arguments.
    let uid = unsafe { libc::geteuid() };
    let volume = open_root(&root)?;
    let device = volume.device;
    if volume.space()?.id != p.volume || volume.handle.metadata()?.ino() != p.root_id {
        return Err(denied());
    }
    let parent_path = original.parent().ok_or_else(denied)?;
    let parent = volume
        .directory(parent_path, Some(p.parent_id.into()))?
        .handle;
    let m = parent.metadata()?;
    if m.uid() != uid || m.mode() & 0o022 != 0 {
        return Err(denied());
    }
    check_absent(&parent, &dest)?;
    let location = destination(data, original, device, uid, Some(p.bin))?;
    if location.files.metadata()?.ino() != p.files_id
        || location.info.metadata()?.ino() != p.info_id
    {
        return Err(denied());
    }
    let info = reopen(&location.info, &info_name)?;
    let moved = reopen(&location.files, &source)?;
    if Identity::of(&info, uid, device)? != p.metadata
        || Identity::of(&moved, uid, device)? != p.payload
    {
        return Err(denied());
    }
    let record = record_bytes(&info, &location, p)?;
    if seal(p, &moved, &record, uid, device, check)? != p.digest {
        return Err(denied());
    }
    // Recheck both names and the original ancestry after hashing. Keep
    // descriptors open until the result and the metadata cleanup are checked.
    let current = open_root(&root)?;
    let current_bin = destination(data, original, device, uid, Some(p.bin))?;
    let checked_parent = current.directory(parent_path, Some(p.parent_id.into()))?;
    let meta = checked_parent.handle.metadata()?;
    if current.handle.metadata()?.ino() != p.root_id
        || current.space()?.id != p.volume
        || current_bin.files.metadata()?.ino() != p.files_id
        || current_bin.info.metadata()?.ino() != p.info_id
        || meta.uid() != uid
        || meta.mode() & 0o022 != 0
        || Identity::of(&reopen(&location.info, &info_name)?, uid, device)? != p.metadata
        || Identity::of(&reopen(&location.files, &source)?, uid, device)? != p.payload
    {
        return Err(denied());
    }
    check_absent(&parent, &dest)?;
    check()?;
    if !execute {
        return Ok(RestoreStatus::Restored);
    }
    // SAFETY: checked immediate basenames, live directory descriptors.
    // RENAME_NOREPLACE also protects a destination created after check_absent.
    if unsafe {
        libc::renameat2(
            location.files.as_raw_fd(),
            source.as_ptr(),
            parent.as_raw_fd(),
            dest.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // The rename is irreversible here. Confine all remaining fallible calls
    // to this closure so an uncertain final state can never authorize retry.
    let finish = || -> io::Result<()> {
        if Identity::of(&reopen(&parent, &dest)?, uid, device)?.ino != p.payload.ino {
            return Err(io::Error::other(
                "Restored item identity changed / 还原对象身份变化",
            ));
        }
        sync(&parent)?;
        sync(&location.files)?;
        if Identity::of(&reopen(&location.info, &info_name)?, uid, device)? != p.metadata {
            return Err(io::Error::other("Trash metadata changed / 回收记录已变化"));
        }
        // SAFETY: remove only the checked, matching metadata entry after success.
        if unsafe { libc::unlinkat(location.info.as_raw_fd(), info_name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        sync(&location.info)
    };
    Ok(match finish() {
        Ok(()) => RestoreStatus::Restored,
        Err(e) => RestoreStatus::NeedsReview(format!(
            "Item moved. Verify the original path and Trash manually. / 已移动，请手动核对原位置和回收站。 ({e})"
        )),
    })
}

pub(crate) fn restore(
    root: &Path,
    receipt: &RecycleReceipt,
    execute: bool,
    cancel: &AtomicBool,
) -> io::Result<RestoreStatus> {
    restore_in(
        &home_data()?,
        root,
        receipt,
        execute,
        &|| crate::check(cancel),
        sync_dir,
    )
}

pub(crate) fn open_trash() -> io::Result<()> {
    use std::process::{Command, Stdio};
    if !["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|var| std::env::var_os(var).is_some_and(|v| !v.is_empty()))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "A desktop session is needed to open Trash / 打开回收站需要图形会话",
        ));
    }
    let status = Command::new("/usr/bin/gio")
        .args(["open", "trash:///"])
        .current_dir("/")
        .env("PATH", "/usr/bin:/bin")
        .env_remove("GIO_EXTRA_MODULES")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            "Open Trash in your file manager / 请在文件管理器中打开回收站",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;
    use std::cell::Cell;
    use std::os::unix::fs::{PermissionsExt, symlink};

    // The path to the synthetic data home is injected into every call, so
    // even a failed test never uses the process's real Trash or HOME.
    struct Sample {
        base: Fixture,
        root: PathBuf,
        data: PathBuf,
        original: PathBuf,
    }
    impl Sample {
        fn new() -> Self {
            let base = Fixture::new();
            let root = base.0.join("tree");
            let data = base.0.join("data");
            let parent = root.join("project");
            fs::create_dir_all(&parent).unwrap();
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
            let original = parent.join("作品 100%.bin");
            Self {
                base,
                root,
                data,
                original,
            }
        }
        fn files(&self) -> PathBuf {
            self.data.join("Trash/files")
        }
        fn payload(&self) -> PathBuf {
            self.files().join(self.original.file_name().unwrap())
        }
        fn record(&self) -> PathBuf {
            self.data.join("Trash/info/作品 100%.bin.trashinfo")
        }
        fn recycle(&self) -> Option<RecycleReceipt> {
            let index = crate::index(&self.root, 1, &AtomicBool::new(false)).unwrap();
            let node = index
                .entries
                .iter()
                .find(|n| n.path == self.original)
                .unwrap();
            let (volume, parent) = crate::checked_parent(&index, node).unwrap();
            let uid = parent.handle.metadata().unwrap().uid();
            let location =
                destination(&self.data, &self.original, volume.device, uid, None).unwrap();
            super::super::move_to_trash(&parent.handle, node, &volume, uid, &location).unwrap()
        }
        fn file(&self) -> RecycleReceipt {
            fs::write(&self.original, b"retained").unwrap();
            self.recycle().expect("must create a valid receipt")
        }
        fn check(&self, receipt: &RecycleReceipt) -> io::Result<()> {
            restore_in(&self.data, &self.root, receipt, false, &|| Ok(()), sync_dir).map(drop)
        }
        fn restore(&self, receipt: &RecycleReceipt) -> io::Result<()> {
            restore_in(&self.data, &self.root, receipt, true, &|| Ok(()), sync_dir)
                .map(|status| assert_eq!(status, RestoreStatus::Restored))
        }
        fn expect_denied(&self, receipt: &RecycleReceipt) {
            assert!(self.check(receipt).is_err());
            assert!(self.restore(receipt).is_err());
        }
    }

    #[test]
    fn cancellation_during_traversal_hash_and_final_check_preserves_the_pair() {
        use std::sync::atomic::Ordering;
        let s = Sample::new();
        fs::create_dir(&s.original).unwrap();
        fs::write(s.original.join("large.bin"), vec![17; 2 << 20]).unwrap();
        let receipt = s.recycle().unwrap();
        let original_record = fs::read(s.record()).unwrap();
        let count = Cell::new(0usize);
        restore_in(
            &s.data,
            &s.root,
            &receipt,
            false,
            &|| {
                count.set(count.get() + 1);
                Ok(())
            },
            sync_dir,
        )
        .unwrap();
        // The 2 MiB file alone takes 16 chunks of 128 KiB each.
        assert!(count.get() > 16);
        for point in [1, 3, count.get() - 4, count.get()] {
            for execute in [false, true] {
                let visited = Cell::new(0usize);
                let cancel = AtomicBool::new(false);
                let result = restore_in(
                    &s.data,
                    &s.root,
                    &receipt,
                    execute,
                    &|| {
                        visited.set(visited.get() + 1);
                        if visited.get() == point {
                            cancel.store(true, Ordering::Release);
                        }
                        crate::check(&cancel)
                    },
                    |_| panic!("cancelled before rename"),
                );
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
                assert!(s.payload().join("large.bin").is_file());
                assert!(!s.original.exists());
                assert_eq!(fs::read(s.record()).unwrap(), original_record);
            }
        }
        s.restore(&receipt).unwrap();
    }

    #[test]
    fn cancellation_after_commit_finishes_the_restore_and_cleans_metadata() {
        use std::sync::atomic::Ordering;
        let s = Sample::new();
        let receipt = s.file();
        let cancel = AtomicBool::new(false);
        let status = restore_in(
            &s.data,
            &s.root,
            &receipt,
            true,
            &|| crate::check(&cancel),
            |dir| {
                cancel.store(true, Ordering::Release);
                sync_dir(dir)
            },
        )
        .unwrap();
        assert_eq!(status, RestoreStatus::Restored);
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(fs::read(&s.original).unwrap(), b"retained");
        assert!(!s.payload().exists() && !s.record().exists());
    }

    #[test]
    fn every_post_move_sync_failure_is_terminal_and_requires_review() {
        for failed_sync in 1..=3 {
            let s = Sample::new();
            let receipt = s.file();
            let count = Cell::new(0);
            let result = restore_in(&s.data, &s.root, &receipt, true, &|| Ok(()), |dir| {
                count.set(count.get() + 1);
                if count.get() == failed_sync {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                sync_dir(dir)
            })
            .unwrap();
            assert!(matches!(result, RestoreStatus::NeedsReview(_)));
            assert_eq!(fs::read(&s.original).unwrap(), b"retained");
            assert!(!s.payload().exists());
            assert_eq!(s.record().exists(), failed_sync < 3);
            s.expect_denied(&receipt);
        }
    }

    #[test]
    fn post_move_metadata_substitution_leaves_the_replacement_intact() {
        let s = Sample::new();
        let receipt = s.file();
        let changed = Cell::new(false);
        let result = restore_in(&s.data, &s.root, &receipt, true, &|| Ok(()), |dir| {
            if !changed.replace(true) {
                fs::rename(s.record(), s.base.0.join("saved"))?;
                fs::write(s.record(), b"not the same record")?;
            }
            sync_dir(dir)
        })
        .unwrap();
        assert!(matches!(result, RestoreStatus::NeedsReview(_)));
        assert_eq!(fs::read(s.record()).unwrap(), b"not the same record");
        assert_eq!(fs::read(&s.original).unwrap(), b"retained");
        assert!(!s.payload().exists());
        s.expect_denied(&receipt);
    }

    #[test]
    fn verified_receipt_roundtrips_after_serialization_and_does_not_replay() {
        let s = Sample::new();
        let receipt = s.file();
        let receipt: RecycleReceipt =
            serde_json::from_slice(&serde_json::to_vec(&receipt).unwrap()).unwrap();
        assert_eq!(receipt.original, s.original);
        let record = fs::read_to_string(s.record()).unwrap();
        assert!(record.contains("%E4%BD%9C%E5%93%81%20100%25.bin"));
        assert!(record.contains("X-SuckMyDisk-SHA256="));
        s.check(&receipt).unwrap();
        s.check(&receipt).unwrap();
        assert_eq!(fs::read_to_string(s.record()).unwrap(), record);
        assert!(!s.original.exists());
        assert_eq!(fs::read(s.payload()).unwrap(), b"retained");
        s.restore(&receipt).unwrap();
        assert_eq!(fs::read(&s.original).unwrap(), b"retained");
        assert!(!s.payload().exists() && !s.record().exists());
        s.expect_denied(&receipt);
        assert_eq!(fs::read(&s.original).unwrap(), b"retained");
    }

    #[test]
    fn nested_directory_and_sparse_file_restore_preserves_contents() {
        use std::os::unix::fs::FileExt;
        let s = Sample::new();
        fs::create_dir_all(s.original.join("deep/inner")).unwrap();
        let path = s.original.join("deep/inner/data");
        let file = File::create(&path).unwrap();
        file.write_all_at(b"prefix", 0).unwrap();
        file.write_all_at(b"suffix", 1 << 26).unwrap();
        let ino = file.metadata().unwrap().ino();
        drop(file);
        let receipt = s.recycle().unwrap();
        s.check(&receipt).unwrap();
        s.restore(&receipt).unwrap();
        let file = File::open(&path).unwrap();
        assert_eq!(file.metadata().unwrap().ino(), ino);
        let mut buf = [0; 6];
        for (offset, want) in [(0, b"prefix"), (1 << 20, &[0; 6]), (1 << 26, b"suffix")] {
            file.read_exact_at(&mut buf, offset).unwrap();
            assert_eq!(&buf, want);
        }
    }

    #[test]
    fn edited_descendants_and_replaced_directories_are_not_restored() {
        for change in ["edit", "replace", "new child", "symlink", "new link"] {
            let s = Sample::new();
            fs::create_dir_all(s.original.join("inner")).unwrap();
            fs::write(s.original.join("inner/target"), b"one").unwrap();
            let receipt = s.recycle().unwrap();
            let file = s.payload().join("inner/target");
            let outside = s.base.0.join("sentinel");
            fs::write(&outside, b"outside").unwrap();
            match change {
                "edit" => fs::write(&file, b"two").unwrap(),
                "replace" => {
                    fs::rename(s.payload(), s.base.0.join("old")).unwrap();
                    fs::create_dir_all(s.payload().join("inner")).unwrap();
                    fs::write(&file, b"one").unwrap();
                }
                "new child" => fs::write(s.payload().join("inner/other"), b"new").unwrap(),
                "symlink" => symlink(&outside, s.payload().join("inner/link")).unwrap(),
                "new link" => fs::hard_link(&file, s.base.0.join("shared")).unwrap(),
                _ => unreachable!(),
            }
            s.expect_denied(&receipt);
            assert!(s.record().is_file() && s.payload().is_dir() && !s.original.exists());
            assert_eq!(fs::read(&outside).unwrap(), b"outside");
        }
    }

    #[test]
    fn forged_receipts_never_choose_another_path_or_unsafe_basename() {
        let s = Sample::new();
        let receipt = s.file();
        for name in [
            "..",
            "../unrelated",
            ".",
            "/absolute",
            "sub/path",
            "",
            "bad\0name",
        ] {
            let mut forged = receipt.clone();
            forged.proof.basename = name.into();
            s.expect_denied(&forged);
        }
        let mut wrong = receipt.clone();
        wrong.original = s.root.join("project").join("another-name");
        s.expect_denied(&wrong);
        wrong.original = s.base.0.join("outside");
        s.expect_denied(&wrong);
        let mut corrupted = receipt.clone();
        corrupted.proof.digest = "0".repeat(64);
        s.expect_denied(&corrupted);
        assert!(restore_in(&s.data, &s.base.0, &receipt, true, &|| Ok(()), sync_dir).is_err());
        s.restore(&receipt).unwrap();
        assert!(!wrong.original.exists());
    }

    #[test]
    fn destination_created_after_preview_survives_and_receipt_is_preserved() {
        let s = Sample::new();
        let receipt = s.file();
        s.check(&receipt).unwrap();
        fs::write(&s.original, b"new work").unwrap();
        assert_eq!(
            s.restore(&receipt).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&s.original).unwrap(), b"new work");
        assert_eq!(fs::read(s.payload()).unwrap(), b"retained");
        assert!(s.record().is_file());
        fs::rename(&s.original, s.base.0.join("new work")).unwrap();
        s.restore(&receipt).unwrap();
        assert_eq!(fs::read(&s.original).unwrap(), b"retained");
    }

    #[test]
    fn parent_replacement_redirect_permissions_and_dangling_target_are_refused() {
        for change in ["swapped", "redirected", "widened", "dangling", "missing"] {
            let s = Sample::new();
            let receipt = s.file();
            let parent = s.original.parent().unwrap();
            let outside = s.base.0.join("outside");
            fs::create_dir(&outside).unwrap();
            match change {
                "swapped" | "redirected" | "missing" => {
                    fs::rename(parent, s.base.0.join("old-parent")).unwrap();
                    if change == "swapped" {
                        fs::create_dir(parent).unwrap();
                    } else if change == "redirected" {
                        symlink(&outside, parent).unwrap();
                    }
                }
                "widened" => {
                    fs::set_permissions(parent, fs::Permissions::from_mode(0o770)).unwrap()
                }
                "dangling" => symlink(outside.join("missing"), &s.original).unwrap(),
                _ => unreachable!(),
            }
            s.expect_denied(&receipt);
            if change == "missing" {
                assert!(!parent.exists())
            }
            if change == "dangling" {
                assert!(s.original.is_symlink())
            }
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            assert_eq!(fs::read(s.payload()).unwrap(), b"retained");
        }
    }

    #[test]
    fn tampering_with_the_metadata_or_bin_blocks_restoration() {
        for change in [
            "metadata", "rename", "link", "missing", "payload", "hardlink",
        ] {
            let s = Sample::new();
            let receipt = s.file();
            let old = s.base.0.join("saved");
            let record = s.record();
            match change {
                "metadata" => fs::write(&record, b"[Trash Info]\nPath=/tmp/other\n").unwrap(),
                "rename" => {
                    fs::rename(&record, &old).unwrap();
                    fs::copy(&old, &record).unwrap();
                }
                "missing" => {
                    fs::rename(record.parent().unwrap(), &old).unwrap();
                }
                "link" => {
                    fs::rename(s.files(), &old).unwrap();
                    symlink(&old, s.files()).unwrap();
                }
                "payload" => {
                    fs::rename(s.payload(), &old).unwrap();
                    symlink(&old, s.payload()).unwrap();
                }
                "hardlink" => fs::hard_link(&record, &old).unwrap(),
                _ => unreachable!(),
            }
            s.expect_denied(&receipt);
            assert!(!s.original.exists());
            if change == "missing" {
                assert!(!record.parent().unwrap().exists());
            }
            assert_eq!(fs::read(s.payload()).unwrap(), b"retained");
        }
    }

    #[test]
    fn files_with_an_external_hardlink_keep_standard_manual_recovery() {
        let s = Sample::new();
        fs::write(&s.original, b"shared").unwrap();
        let outside = s.base.0.join("other");
        fs::hard_link(&s.original, &outside).unwrap();
        assert!(s.recycle().is_none());
        assert_eq!(fs::read(outside).unwrap(), b"shared");
        assert_eq!(fs::read(s.payload()).unwrap(), b"shared");
        assert!(
            fs::read_to_string(s.record())
                .unwrap()
                .starts_with("[Trash Info]\nPath=")
        );
    }
}
