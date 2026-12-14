//! Metadata-only fast path. Every ambiguous result falls back to the
//! original openat2/fstat path, including systems without STATX_MNT_ID.
use super::{Node, mount_bytes};
use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

const REQUIRED: u32 = libc::STATX_TYPE
    | libc::STATX_INO
    | libc::STATX_NLINK
    | libc::STATX_SIZE
    | libc::STATX_BLOCKS
    | libc::STATX_MTIME
    | libc::STATX_MNT_ID;

fn query(parent: &File, name: &CStr, flags: i32) -> Option<libc::statx> {
    let mut out = std::mem::MaybeUninit::<libc::statx>::uninit();
    // SAFETY: the directory handle and NUL-terminated name remain alive
    // and the syscall receives a full-sized aligned result buffer.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_statx,
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::AT_NO_AUTOMOUNT | libc::AT_SYMLINK_NOFOLLOW | flags,
            libc::STATX_BASIC_STATS | libc::STATX_MNT_ID,
            out.as_mut_ptr(),
        )
    };
    if rc != 0 {
        return None;
    }
    // SAFETY: a successful statx initialized the result. Check stx_mask
    // separately before trusting the individual fields.
    Some(unsafe { out.assume_init() })
}

#[derive(Default)]
pub(super) struct Lookup {
    initial: AtomicUsize,
    result: OnceLock<Option<Boundary>>,
}

impl Lookup {
    pub(super) fn boundary(&self, root: &File, device: u64) -> Option<&Boundary> {
        // Tiny scans can finish faster than reading mountinfo. Only count
        // the first few entries, never contend on a counter in the hot loop.
        if let Some(cached) = self.result.get() {
            return cached.as_ref();
        }
        if self.initial.fetch_add(1, Ordering::Relaxed) < 64 {
            return None;
        }
        self.result
            .get_or_init(|| Boundary::probe(root, device))
            .as_ref()
    }
}

pub(super) struct Boundary {
    device: u64,
    mount: u64,
    // AT_NO_AUTOMOUNT alone cannot block an already mounted filesystem.
    // Send any existing mount-point basename through RESOLVE_NO_XDEV,
    // even a file bind mount with the same st_dev as our root.
    mounted: HashSet<Vec<u8>>,
}

fn mounted_names(table: &[u8], mount: u64) -> Option<HashSet<Vec<u8>>> {
    let mut names = HashSet::new();
    let mut found = false;
    let wanted = mount.to_string();
    for row in table.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
        let mut fields = row.split(|&b| b == b' ');
        found |= fields.next()? == wanted.as_bytes();
        if fields.next()? == wanted.as_bytes() {
            let point = fields.nth(2)?;
            if !point.starts_with(b"/") {
                return None;
            }
            let name = point.rsplit(|&b| b == b'/').next()?;
            names.insert(mount_bytes(name)?);
        }
    }
    found.then_some(names)
}

impl Boundary {
    fn probe(root: &File, device: u64) -> Option<Self> {
        let meta = query(root, c"", libc::AT_EMPTY_PATH)?;
        if meta.stx_mask & REQUIRED != REQUIRED
            || meta.stx_mnt_id == 0
            || meta.stx_ino == 0
            || meta.stx_nlink == 0
            || u32::from(meta.stx_mode) & libc::S_IFMT != libc::S_IFDIR
            || libc::makedev(meta.stx_dev_major, meta.stx_dev_minor) != device
        {
            return None;
        }
        // Read once per scan, bounded even in namespaces with many mounts.
        const LIMIT: u64 = 4 << 20;
        let mut table = Vec::new();
        File::open("/proc/self/mountinfo")
            .ok()?
            .take(LIMIT + 1)
            .read_to_end(&mut table)
            .ok()?;
        if table.len() as u64 > LIMIT {
            return None;
        }
        Some(Self {
            device,
            mount: meta.stx_mnt_id,
            mounted: mounted_names(&table, meta.stx_mnt_id)?,
        })
    }

    pub(super) fn inspect(&self, parent: &File, name: &OsStr, inode: u64) -> Option<Metadata> {
        let name = name.as_bytes();
        if name.is_empty()
            || name == b"."
            || name == b".."
            || name.contains(&b'/')
            || self.mounted.contains(name)
        {
            return None;
        }
        let name = CString::new(name).ok()?;
        self.validate(query(parent, &name, 0)?, inode)
    }

    fn validate(&self, meta: libc::statx, inode: u64) -> Option<Metadata> {
        // An event can replace a name or add a mount after enumeration.
        // Never trust a stale mount table or a matching inode alone.
        if meta.stx_mask & REQUIRED != REQUIRED
            || meta.stx_mnt_id != self.mount
            || libc::makedev(meta.stx_dev_major, meta.stx_dev_minor) != self.device
            || meta.stx_attributes
                & (libc::STATX_ATTR_AUTOMOUNT | libc::STATX_ATTR_MOUNT_ROOT) as u64
                != 0
            || meta.stx_ino == 0
            || meta.stx_ino != inode
            || meta.stx_nlink == 0
        {
            return None;
        }
        let is_dir = match u32::from(meta.stx_mode) & libc::S_IFMT {
            libc::S_IFREG => false,
            libc::S_IFDIR => true,
            _ => return None,
        };
        let bytes = meta.stx_blocks.checked_mul(512)?;
        Some(Metadata {
            is_dir,
            bytes: if is_dir { 0 } else { bytes },
            logical: if is_dir { 0 } else { meta.stx_size },
            modified: meta.stx_mtime.tv_sec,
            id: meta.stx_ino.into(),
            links: meta.stx_nlink.into(),
        })
    }
}

pub(super) struct Metadata {
    is_dir: bool,
    bytes: u64,
    logical: u64,
    modified: i64,
    id: u128,
    links: u64,
}

impl Metadata {
    pub(super) fn into_node(self, path: PathBuf) -> Node {
        Node {
            path,
            is_dir: self.is_dir,
            bytes: self.bytes,
            logical: self.logical,
            modified: self.modified,
            id: self.id,
            links: self.links,
            incomplete: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::open_root;
    use super::*;
    use crate::tests::Fixture;
    use std::fs;
    use std::os::unix::fs::{DirEntryExt, symlink};

    #[test]
    fn existing_mounts_include_binds_and_preserve_raw_names() {
        let table = b"7 3 8:1 / / rw - ext4 /dev/a rw\n\
                      8 7 8:1 /file /a/b\\040c\\134\xff rw - ext4 /dev/a rw\n\
                      9 7 0:1 / /remote rw - nfs example rw\n\
                      10 9 0:2 / /remote/child rw - tmpfs none rw\n";
        assert_eq!(
            mounted_names(table, 7).unwrap(),
            HashSet::from([b"b c\\\xff".to_vec(), b"remote".to_vec()])
        );
        assert!(mounted_names(table, 99).is_none());
        assert!(mounted_names(b"7 3 8:1 / / rw\n8 7 8:1 /", 7).is_none());
        assert!(mounted_names(b"7 3 8:1 / / rw\n8 7 8:1 / /bad\\12", 7).is_none());
    }

    #[test]
    fn incomplete_or_inconsistent_statx_requires_the_handle_path() {
        let boundary = Boundary {
            device: libc::makedev(8, 1),
            mount: 7,
            mounted: HashSet::new(),
        };
        // SAFETY: statx is a C output buffer of integer fields.
        let mut meta: libc::statx = unsafe { std::mem::zeroed() };
        meta.stx_mask = libc::STATX_BASIC_STATS | libc::STATX_MNT_ID;
        meta.stx_mnt_id = 7;
        meta.stx_dev_major = 8;
        meta.stx_dev_minor = 1;
        meta.stx_mode = libc::S_IFREG as u16;
        meta.stx_nlink = 2;
        meta.stx_ino = 42;
        meta.stx_blocks = 8;
        meta.stx_size = 1 << 34;
        meta.stx_mtime.tv_sec = -12;
        let good = boundary.validate(meta, 42).unwrap();
        assert_eq!(
            (good.bytes, good.logical, good.modified),
            (4096, 1 << 34, -12)
        );
        for bit in [
            libc::STATX_TYPE,
            libc::STATX_INO,
            libc::STATX_NLINK,
            libc::STATX_MTIME,
            libc::STATX_SIZE,
            libc::STATX_BLOCKS,
            libc::STATX_MNT_ID,
        ] {
            let mut missing = meta;
            missing.stx_mask &= !bit;
            assert!(boundary.validate(missing, 42).is_none());
        }
        assert!(boundary.validate(meta, 41).is_none());
        let rejected = |change: fn(&mut libc::statx)| {
            let mut changed = meta;
            change(&mut changed);
            assert!(boundary.validate(changed, 42).is_none());
        };
        rejected(|m| m.stx_mnt_id += 1); // even on the same device
        rejected(|m| m.stx_dev_minor += 1);
        rejected(|m| m.stx_nlink = 0);
        rejected(|m| m.stx_mode = libc::S_IFLNK as u16);
        rejected(|m| m.stx_mode = libc::S_IFIFO as u16);
        rejected(|m| m.stx_attributes = libc::STATX_ATTR_AUTOMOUNT as u64);
        rejected(|m| m.stx_attributes = libc::STATX_ATTR_MOUNT_ROOT as u64);
        rejected(|m| m.stx_blocks = u64::MAX);
    }

    #[test]
    fn scan_and_disabled_fast_path_both_match_handle_metadata() {
        let f = Fixture::new();
        let sparse = f.0.join(OsStr::from_bytes(b"sparse-\xff"));
        File::create(&sparse).unwrap().set_len(1 << 34).unwrap();
        fs::hard_link(&sparse, f.0.join("hard link")).unwrap();
        fs::create_dir(f.0.join("中文")).unwrap();
        fs::write(f.0.join("plain"), b"abc").unwrap();
        symlink(&sparse, f.0.join("symlink")).unwrap();
        for disabled in [false, true] {
            let volume = open_root(&f.0).unwrap();
            if disabled {
                assert!(volume.lookup.result.set(None).is_ok());
            }
            for _ in 0..64 {
                assert!(
                    volume
                        .lookup
                        .boundary(&volume.handle, volume.device)
                        .is_none()
                );
            }
            let dir = volume.directory(&f.0, None).unwrap();
            for entry in dir.entries {
                let entry = entry.unwrap();
                let name = entry.file_name();
                let path = f.0.join(&name);
                let expected = volume
                    .inspect_by_handle(&dir.handle, &name, path.clone())
                    .unwrap();
                assert_eq!(volume.inspect(&dir.handle, entry, path).unwrap(), expected);
            }
            assert!(volume.lookup.result.get().is_some());
        }
    }

    #[test]
    fn replacement_and_disappearance_are_rechecked_by_handle() {
        let f = Fixture::new();
        let path = f.0.join("original");
        fs::write(&path, b"before").unwrap();
        let volume = open_root(&f.0).unwrap();
        for _ in 0..65 {
            volume.lookup.boundary(&volume.handle, volume.device);
        }
        let mut dir = volume.directory(&f.0, None).unwrap();
        let old = dir.entries.next().unwrap().unwrap();
        fs::rename(&path, f.0.join("moved")).unwrap();
        fs::write(&path, b"new").unwrap();
        if let Some(Some(boundary)) = volume.lookup.result.get() {
            assert!(
                boundary
                    .inspect(&dir.handle, &old.file_name(), old.ino())
                    .is_none()
            );
        }
        let new = volume
            .inspect(&dir.handle, old, path.clone())
            .unwrap()
            .unwrap();
        assert_eq!(new.logical, 3);
        let entry = fs::read_dir(&f.0)
            .unwrap()
            .flatten()
            .find(|e| e.path() == path)
            .unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            volume.inspect(&dir.handle, entry, path).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
}
