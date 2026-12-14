use super::{Directory, Space};
use smd_core::Node;
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
#[cfg(target_env = "gnu")]
use std::os::unix::fs::DirEntryExt;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::PathBuf;
use std::{io, path::Path};

// libc currently exposes struct statx on GNU Linux only.
#[cfg(target_env = "gnu")]
#[path = "linux_scan.rs"]
mod scan;
#[path = "linux_trash.rs"]
mod trash;
pub(super) use trash::{RestoreProof, open_trash, recycle, restore};

pub(super) struct Volume {
    root: PathBuf,
    handle: File,
    device: u64,
    // Fingerprinting, reading and recovery never initialize the scan fast path.
    #[cfg(target_env = "gnu")]
    lookup: scan::Lookup,
}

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

pub(super) fn open_root(root: &Path) -> io::Result<Volume> {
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
            | libc::MSDOS_SUPER_MAGIC
            | 0x2011BAB0 // exFAT
            | 0x7366746E // ntfs3
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported scan filesystem",
        ));
    }
    Ok(Volume {
        root: root.to_owned(),
        device: handle.metadata()?.dev(),
        handle,
        #[cfg(target_env = "gnu")]
        lookup: scan::Lookup::default(),
    })
}

impl Volume {
    pub(super) fn root_id(&self) -> io::Result<u128> {
        let id = self.handle.metadata()?.ino();
        if id == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(id.into())
    }

    pub(super) fn file_id(&self, path: &Path) -> io::Result<u128> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let meta = open(self.handle.as_raw_fd(), name, false)?.metadata()?;
        if !meta.is_file() || meta.dev() != self.device || meta.ino() == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(meta.ino().into())
    }

    pub(super) fn open_verified(&self, directory: &Directory, node: &Node) -> io::Result<File> {
        let name = node.path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let handle = open(directory.handle.as_raw_fd(), name, false)?;
        let meta = handle.metadata()?;
        if !meta.is_file()
            || meta.dev() != self.device
            || u128::from(meta.ino()) != node.id
            || meta.nlink() != 1
            || meta.len() != node.logical
            || meta.mtime() != node.modified
        {
            return Err(io::Error::other("file changed since scan"));
        }
        // Reopen the verified O_PATH descriptor, never the name in the tree.
        File::open(format!("/proc/self/fd/{}", handle.as_raw_fd()))
    }

    pub(super) fn space(&self) -> io::Result<Space> {
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: the open handle remains live and statvfs is initialized on success.
        if unsafe { libc::fstatvfs(self.handle.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstatvfs returned success.
        let stat = unsafe { stat.assume_init() };
        let bytes = |blocks: u64| {
            blocks
                .checked_mul(stat.f_frsize)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "volume size overflow"))
        };
        Ok(Space {
            total: bytes(stat.f_blocks)?,
            free: bytes(stat.f_bavail)?,
            id: format!("linux:{:x}:{:x}", stat.f_fsid, self.device),
        })
    }

    pub(super) fn directory(&self, path: &Path, expected: Option<u128>) -> io::Result<Directory> {
        let rel = path
            .strip_prefix(&self.root)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let handle = if rel.as_os_str().is_empty() {
            self.handle.try_clone()?
        } else if rel.as_os_str().as_bytes().len() < libc::PATH_MAX as usize {
            open(self.handle.as_raw_fd(), rel.as_os_str(), false)?
        } else {
            // Segment overlong paths, keeping the descriptor budget independent of depth.
            let mut dir = self.handle.try_clone()?;
            for part in rel.iter() {
                let next = open(dir.as_raw_fd(), part, false)?;
                if !next.metadata()?.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
                dir = next;
            }
            dir
        };
        let meta = handle.metadata()?;
        if !meta.is_dir()
            || meta.dev() != self.device
            || expected.is_some_and(|id| id != u128::from(meta.ino()))
        {
            return Err(io::Error::other("directory changed while scanning"));
        }
        // Enumerate this exact directory, even if an ancestor was renamed.
        let entries = fs::read_dir(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
        Ok(Directory { entries, handle })
    }

    pub(super) fn inspect(
        &self,
        parent: &File,
        entry: fs::DirEntry,
        path: PathBuf,
    ) -> io::Result<Option<Node>> {
        // Only names from this directory's read_dir iterator reach this point.
        // Directory traversal and all operations on actual data still go
        // through openat2 and revalidate the resulting descriptor.
        let name = entry.file_name();
        #[cfg(target_env = "gnu")]
        if let Some(boundary) = self.lookup.boundary(&self.handle, self.device)
            && let Some(meta) = boundary.inspect(parent, &name, entry.ino())
        {
            return Ok(Some(meta.into_node(path)));
        }
        self.inspect_by_handle(parent, &name, path)
    }

    fn inspect_by_handle(
        &self,
        parent: &File,
        name: &OsStr,
        path: PathBuf,
    ) -> io::Result<Option<Node>> {
        let handle = match open(parent.as_raw_fd(), name, false) {
            Err(e) if matches!(e.raw_os_error(), Some(libc::EXDEV | libc::ELOOP)) => {
                return Ok(None);
            }
            result => result?,
        };
        let meta = handle.metadata()?;
        if meta.dev() != self.device || !(meta.is_file() || meta.is_dir()) {
            return Ok(None);
        }
        if meta.ino() == 0 || meta.nlink() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing file identity",
            ));
        }
        let bytes = meta.blocks().checked_mul(512).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "allocation size overflow")
        })?;
        Ok(Some(Node {
            path,
            is_dir: meta.is_dir(),
            bytes: if meta.is_dir() { 0 } else { bytes },
            logical: if meta.is_dir() { 0 } else { meta.len() },
            modified: meta.mtime(),
            id: meta.ino().into(),
            links: meta.nlink(),
            incomplete: false,
        }))
    }
}

// mountinfo escapes whitespace and backslashes as octal sequences. Do not
// round-trip mount names through UTF-8.
fn mount_point(line: &[u8]) -> Option<PathBuf> {
    let mut fields = line.split(|&b| b == b' ');
    let root = fields.nth(3)?;
    let path = fields.next()?;
    fields.find(|&v| v == b"-")?;
    let kind = fields.next()?;
    if !matches!(
        kind,
        b"ext2"
            | b"ext3"
            | b"ext4"
            | b"xfs"
            | b"btrfs"
            | b"f2fs"
            | b"vfat"
            | b"exfat"
            | b"ntfs3"
            | b"overlay"
            | b"tmpfs"
    ) {
        return None;
    }
    if root != b"/" && path != b"/" && kind != b"btrfs" {
        return None;
    }
    // Keep transient pseudo mounts out of the user-facing disk picker.
    if matches!(kind, b"tmpfs" | b"overlay") && path != b"/" {
        return None;
    }
    let path = PathBuf::from(OsStr::from_bytes(&mount_bytes(path)?));
    path.is_absolute().then_some(path)
}

fn mount_bytes(path: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut src = path.iter().copied();
    while let Some(b) = src.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        bytes.push(match [src.next()?, src.next()?, src.next()?] {
            [b'0', b'4', b'0'] => b' ',
            [b'0', b'1', b'1'] => b'\t',
            [b'0', b'1', b'2'] => b'\n',
            [b'1', b'3', b'4'] => b'\\',
            _ => return None,
        });
    }
    Some(bytes)
}

/// Local mounts in this process's mount namespace. Discovery never walks them.
pub fn volumes() -> Vec<PathBuf> {
    let Ok(table) = fs::read("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let mut paths: Vec<_> = table
        .split(|&b| b == b'\n')
        .filter_map(mount_point)
        .filter(|path| open_root(path).is_ok())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mount_paths_are_decoded_without_consulting_remote_mounts() {
        assert_eq!(
            mount_point(br"99 1 8:1 / /media/a\040b\134c rw - ext4 /dev/sdb rw"),
            Some(PathBuf::from(r"/media/a b\c"))
        );
        assert_eq!(mount_point(b"99 1 8:1 / /net rw - cifs //host fs"), None);
        assert_eq!(
            mount_point(b"99 1 8:1 / /net rw - fuse.sshfs host fs"),
            None
        );
        assert_eq!(
            mount_point(b"99 1 8:1 /sub /bind rw - ext4 /dev/sdb rw"),
            None
        );
    }
}
