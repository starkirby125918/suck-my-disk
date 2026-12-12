use super::{Directory, Entry};
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::{io, path::Path};

pub(super) struct Volume(u64);

// O_PATH never opens a file for data access, even for a FIFO or device.
// Resolve the root without any symlinks. Below it also reject bind mounts.
fn open(parent: RawFd, name: &OsStr, root: bool) -> io::Result<File> {
    let name = CString::new(name.as_bytes())?;
    // SAFETY: open_how consists only of integer fields and requires zero defaults.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_CLOEXEC | libc::O_PATH | libc::O_NOFOLLOW) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS;
    if root {
        how.flags |= libc::O_DIRECTORY as u64;
    } else {
        how.resolve |= libc::RESOLVE_NO_XDEV;
    }
    // SAFETY: the C string and the initialized open_how live through the syscall.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            parent,
            name.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat2 returned a new descriptor owned by this function.
    Ok(unsafe { File::from_raw_fd(fd as RawFd) })
}

fn directory(handle: File) -> io::Result<Directory> {
    // Enumerate this exact directory, even if an ancestor was renamed.
    let entries = fs::read_dir(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
    Ok(Directory { entries, handle })
}

pub(super) fn open_root(root: &Path) -> io::Result<(Volume, Directory)> {
    let handle = open(libc::AT_FDCWD, root.as_os_str(), true)?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: on success fstatfs fills the output struct for the open root.
    if unsafe { libc::fstatfs(handle.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatfs succeeded.
    let kind = unsafe { info.assume_init() }.f_type;
    // NO_XDEV protects descendants only. Avoid enumerating an explicitly
    // selected network share, a pseudo filesystem or an unknown FUSE root.
    if !matches!(
        kind,
        libc::EXT4_SUPER_MAGIC
            | libc::XFS_SUPER_MAGIC
            | libc::BTRFS_SUPER_MAGIC
            | libc::F2FS_SUPER_MAGIC
            | libc::TMPFS_MAGIC
            | libc::OVERLAYFS_SUPER_MAGIC
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported scan filesystem",
        ));
    }
    Ok((Volume(handle.metadata()?.dev()), directory(handle)?))
}

impl Volume {
    pub(super) fn inspect(&self, parent: &File, entry: fs::DirEntry) -> io::Result<Entry> {
        let handle = match open(parent.as_raw_fd(), &entry.file_name(), false) {
            Err(e) if matches!(e.raw_os_error(), Some(libc::EXDEV | libc::ELOOP)) => {
                return Ok(Entry::Skip);
            }
            result => result?,
        };
        let meta = handle.metadata()?;
        if meta.dev() != self.0 {
            return Ok(Entry::Skip);
        }
        if meta.is_dir() {
            return directory(handle).map(Box::new).map(Entry::Directory);
        }
        if !meta.is_file() {
            return Ok(Entry::Skip);
        }
        if meta.ino() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing file identity",
            ));
        }
        Ok(Entry::File {
            id: meta.ino().into(),
            logical: meta.len(),
            allocated: meta.blocks().checked_mul(512).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "allocation size overflow")
            })?,
        })
    }
}
