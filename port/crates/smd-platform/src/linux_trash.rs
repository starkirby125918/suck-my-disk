//! freedesktop Trash, without a session bus. All operations below a selected
//! directory use descriptors, including the final non-overwriting rename.
use super::{Directory, Volume, open, open_root, volumes};
use smd_core::Node;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path, PathBuf};

#[path = "linux_restore.rs"]
mod restore_api;
pub(crate) use restore_api::{RestoreProof, open_trash, restore};

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe or unavailable trash location",
    )
}

fn private_dir(parent: &File, name: &OsStr, uid: u32, create: bool) -> io::Result<File> {
    let component = CString::new(name.as_bytes())?;
    // SAFETY: parent is live, and component is one NUL-terminated basename.
    if create && unsafe { libc::mkdirat(parent.as_raw_fd(), component.as_ptr(), 0o700) } != 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::AlreadyExists {
            return Err(err);
        }
    }
    let dir = open(parent.as_raw_fd(), name, false)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return Err(denied());
    }
    Ok(dir)
}

fn home_data() -> io::Result<PathBuf> {
    let path = std::env::var_os("XDG_DATA_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .ok_or_else(denied)?;
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(denied());
    }
    Ok(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Bin {
    Home,
    Shared,
    Private,
}

struct Trash {
    bin: Bin,
    files: File,
    info: File,
    original: PathBuf,
}

fn trash(dir: &File, uid: u32, original: PathBuf, bin: Bin, create: bool) -> io::Result<Trash> {
    Ok(Trash {
        bin,
        files: private_dir(dir, OsStr::new("files"), uid, create)?,
        info: private_dir(dir, OsStr::new("info"), uid, create)?,
        original,
    })
}

// Presence of a prior bin means restore lookup. It must neither create
// directories nor fall through to a different bin with the same basename.
fn destination(
    data: &Path,
    path: &Path,
    device: u64,
    uid: u32,
    prior: Option<Bin>,
) -> io::Result<Trash> {
    let create = prior.is_none();
    let home_trash = data.join("Trash");
    if path.starts_with(&home_trash) || home_trash.starts_with(path) {
        return Err(denied());
    }
    // Only create missing components after verifying the nearest ancestor.
    let mut base = data;
    let mut missing = Vec::new();
    let volume = loop {
        match open_root(base) {
            // With a separate volume, recycling may never have needed to
            // create the home data directory. Preserve that on restore.
            Err(e) if prior != Some(Bin::Home) && e.kind() == io::ErrorKind::NotFound => {
                missing.push(base.file_name().ok_or_else(denied)?);
                base = base.parent().ok_or_else(denied)?;
            }
            result => break result?,
        }
    };
    if volume.device == device {
        if prior.is_some_and(|bin| bin != Bin::Home) {
            return Err(denied());
        }
        let mut dir = volume.handle;
        let base_meta = dir.metadata()?;
        if base_meta.uid() != uid || base_meta.mode() & 0o022 != 0 {
            return Err(denied());
        }
        for name in missing.into_iter().rev() {
            dir = private_dir(&dir, name, uid, create)?;
        }
        return trash(
            &private_dir(&dir, OsStr::new("Trash"), uid, create)?,
            uid,
            path.to_owned(),
            Bin::Home,
            create,
        );
    }
    if prior == Some(Bin::Home) {
        return Err(denied());
    }
    // The home directory is on another device. Never copy across volumes.
    let top = volumes()
        .into_iter()
        .filter(|p| path.starts_with(p))
        .max_by_key(|p| p.components().count())
        .ok_or_else(denied)?;
    let volume = open_root(&top)?;
    if volume.device != device || path == top {
        return Err(denied());
    }
    let relative = path.strip_prefix(&top).map_err(|_| denied())?.to_owned();
    if relative.iter().any(crate::private_name) {
        return Err(denied());
    }
    let shared = || {
        let common = open(volume.handle.as_raw_fd(), OsStr::new(".Trash"), false)?;
        let meta = common.metadata()?;
        if !meta.is_dir() || meta.mode() & 0o1000 == 0 || ![0, uid].contains(&meta.uid()) {
            return Err(denied());
        }
        trash(
            &private_dir(&common, OsStr::new(&uid.to_string()), uid, create)?,
            uid,
            relative.clone(),
            Bin::Shared,
            create,
        )
    };
    match if prior == Some(Bin::Private) {
        Err(denied())
    } else {
        shared()
    } {
        Ok(location) => Ok(location),
        Err(e) if prior == Some(Bin::Shared) => Err(e),
        Err(_) => trash(
            &private_dir(
                &volume.handle,
                OsStr::new(&format!(".Trash-{uid}")),
                uid,
                create,
            )?,
            uid,
            relative,
            Bin::Private,
            create,
        ),
    }
}

fn encode(path: &Path) -> String {
    use std::fmt::Write;
    let mut value = String::new();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            value.push(char::from(byte));
        } else {
            write!(&mut value, "%{byte:02X}").expect("formatting a string");
        }
    }
    value
}

fn deletion_date() -> io::Result<String> {
    // SAFETY: time accepts a null output pointer; localtime_r fills our private
    // buffer when it returns a non-null pointer.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
        if now == -1 || libc::localtime_r(&now, tm.as_mut_ptr()).is_null() {
            return Err(io::Error::last_os_error());
        }
        tm.assume_init()
    };
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    ))
}

fn reserve(info: &File, name: &CString) -> io::Result<File> {
    // SAFETY: info identifies a checked private directory, name has no path
    // separators, the O_CREAT call includes a mode, and the returned fd is new.
    let fd = unsafe {
        libc::openat(
            info.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful exclusive open above owns this descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn sync_dir(dir: &File) -> io::Result<()> {
    File::open(format!("/proc/self/fd/{}", dir.as_raw_fd()))?.sync_all()
}

fn verify(source: &File, node: &Node, device: u64, uid: u32) -> io::Result<()> {
    let m = source.metadata()?;
    if m.dev() != device
        || m.uid() != uid
        || u128::from(m.ino()) != node.id
        || m.nlink() != node.links
        || m.is_dir() != node.is_dir
        || (!node.is_dir && (!m.is_file() || m.len() != node.logical || m.mtime() != node.modified))
        || (node.is_dir && m.mtime() > node.modified)
    {
        return Err(io::Error::other("item changed since scan"));
    }
    Ok(())
}

fn move_to_trash(
    parent: &File,
    node: &Node,
    volume: &Volume,
    uid: u32,
    location: &Trash,
) -> io::Result<Option<crate::RecycleReceipt>> {
    let device = volume.device;
    let name = node.path.file_name().ok_or_else(denied)?;
    let original = CString::new(name.as_bytes())?;
    let date = deletion_date()?;
    let record = format!(
        "[Trash Info]\nPath={}\nDeletionDate={date}\n",
        encode(&location.original)
    );
    let base = name
        .to_str()
        .filter(|s| s.len() <= 220)
        .unwrap_or("smd-item");
    for counter in 0..1000 {
        let target = if counter == 0 {
            base.to_owned()
        } else {
            format!("{base}.{counter}")
        };
        let info = CString::new(format!("{target}.trashinfo"))?;
        let new = CString::new(target.as_bytes())?;
        let mut record_file = match reserve(&location.info, &info) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            r => r?,
        };
        let result = (|| {
            record_file.write_all(record.as_bytes())?;
            record_file.sync_all()?;
            sync_dir(&location.info)?;
            let source = open(parent.as_raw_fd(), name, false)?;
            verify(&source, node, device, uid)?;
            // SAFETY: both descriptors and both C strings stay live; the
            // kernel refuses overwrite, cross-mount moves, and unsupported flags.
            if unsafe {
                libc::renameat2(
                    parent.as_raw_fd(),
                    original.as_ptr(),
                    location.files.as_raw_fd(),
                    new.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })();
        if let Err(err) = result {
            // Only clean up our own just-created record. Never unlink a target
            // or follow a replacement at its original location.
            let record_name = OsStr::from_bytes(info.as_bytes());
            if let Ok(current) = open(location.info.as_raw_fd(), record_name, false)
                && current.metadata()?.ino() == record_file.metadata()?.ino()
            {
                // SAFETY: the private info directory and record name are live.
                unsafe {
                    libc::unlinkat(location.info.as_raw_fd(), info.as_ptr(), 0);
                }
            }
            if err.kind() == io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(err);
        }
        // Keep the metadata on every post-move error for manual recovery.
        let moved = open(location.files.as_raw_fd(), OsStr::new(&target), false)?;
        verify(&moved, node, device, uid)?;
        sync_dir(&location.files)?;
        sync_dir(parent)?;
        // The move has succeeded. An inability to record an unambiguous
        // restore proof must not be reported as a failed recycle or retried.
        return Ok(restore_api::capture(
            volume,
            parent,
            node,
            location,
            &target,
            &record_file,
            &moved,
        )
        .ok());
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

pub(crate) fn recycle(
    volume: &Volume,
    directory: &Directory,
    node: &Node,
) -> io::Result<Option<crate::RecycleReceipt>> {
    // SAFETY: geteuid takes no arguments.
    let uid = unsafe { libc::geteuid() };
    let parent = &directory.handle;
    let meta = parent.metadata()?;
    if meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(denied());
    }
    let source = open(
        parent.as_raw_fd(),
        node.path.file_name().ok_or_else(denied)?,
        false,
    )?;
    verify(&source, node, volume.device, uid)?;
    let location = destination(&home_data()?, &node.path, volume.device, uid, None)?;
    move_to_trash(parent, node, volume, uid, &location)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn overlapping_bin_and_recycle_target_cannot_create_any_paths() {
        let f = Fixture::new();
        let source = f.0.join("work");
        fs::create_dir(&source).unwrap();
        let meta = source.metadata().unwrap();
        let data = source.join("fresh/share");
        let bin = data.join("Trash");
        let check = |target: &Path| {
            assert!(destination(&data, target, meta.dev(), meta.uid(), None).is_err());
            assert!(!source.join("fresh").exists());
        };
        check(&source);
        check(&data);
        check(&bin);
        check(&bin.join("files/payload"));
        check(&bin.join("info/payload.trashinfo"));
        // An alias of the candidate may not be used as a bin either.
        let redirect = f.0.join("redirect");
        symlink(&source, &redirect).unwrap();
        assert!(
            destination(
                &redirect.join("fresh/share"),
                &source,
                meta.dev(),
                meta.uid(),
                None
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(source).unwrap().count(), 0);
    }

    #[test]
    fn destinations_with_untrusted_ancestors_do_not_create_a_bin() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        let untrusted = f.0.join("shared");
        fs::create_dir(&untrusted).unwrap();
        fs::set_permissions(&untrusted, fs::Permissions::from_mode(0o770)).unwrap();
        let meta = untrusted.metadata().unwrap();
        assert!(
            destination(
                &untrusted.join("cache"),
                &f.0.join("elsewhere"),
                meta.dev(),
                meta.uid(),
                None
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(untrusted).unwrap().count(), 0);
    }

    #[test]
    fn private_trash_refuses_symlinks_and_other_users() {
        let f = Fixture::new();
        let source = f.0.join("source");
        let data = f.0.join("data");
        let real = f.0.join("elsewhere");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&real).unwrap();
        symlink(&real, &data).unwrap();
        let meta = source.metadata().unwrap();
        assert!(destination(&data, &source, meta.dev(), meta.uid(), None).is_err());
        assert!(destination(&real, &source, meta.dev(), meta.uid().wrapping_add(1), None).is_err());
        assert_eq!(fs::read_dir(&real).unwrap().count(), 0);
    }

    #[test]
    fn fixture_recycle_preserves_content_and_does_not_overwrite_either_half() {
        // Inject a private data directory, never consult HOME or the real trash.
        let f = Fixture::new();
        let source = f.0.join("source");
        let file = source.join("a b");
        fs::create_dir(&source).unwrap();
        fs::write(&file, b"source bytes").unwrap();
        let tree = crate::index(&source, 1, &AtomicBool::new(false)).unwrap();
        let meta = source.metadata().unwrap();
        let data = f.0.join("isolated");
        let location = destination(&data, &file, meta.dev(), meta.uid(), None).unwrap();
        fs::write(data.join("Trash/files/a b"), b"retained").unwrap();
        fs::write(data.join("Trash/info/a b.1.trashinfo"), b"retained").unwrap();
        let parent = open_root(&source).unwrap();
        move_to_trash(
            &parent.handle,
            &tree.entries[0],
            &parent,
            meta.uid(),
            &location,
        )
        .unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read(data.join("Trash/files/a b")).unwrap(), b"retained");
        assert_eq!(
            fs::read(data.join("Trash/info/a b.1.trashinfo")).unwrap(),
            b"retained"
        );
        assert!(!data.join("Trash/info/a b.trashinfo").exists());
        let record = fs::read_to_string(data.join("Trash/info/a b.2.trashinfo")).unwrap();
        assert!(record.starts_with(&format!(
            "[Trash Info]\nPath={}\nDeletionDate=",
            encode(&file)
        )));
        assert_eq!(
            fs::read(data.join("Trash/files/a b.2")).unwrap(),
            b"source bytes"
        );
    }

    #[test]
    fn original_paths_are_byte_preserving_and_cannot_inject_records() {
        assert_eq!(
            encode(Path::new(OsStr::from_bytes(b"/home/a b/%\n\xff"))),
            "/home/a%20b/%25%0A%FF"
        );
        assert_eq!(deletion_date().unwrap().len(), 19);
    }
}
