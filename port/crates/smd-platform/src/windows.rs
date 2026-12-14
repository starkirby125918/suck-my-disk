use super::{Directory, Space};
use smd_core::Node;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileBasicInfo, FileIdInfo,
    FileStandardInfo, GetDiskFreeSpaceExW, GetDriveTypeW, GetFileAttributesW,
    GetFileInformationByHandleEx, GetLogicalDrives, INVALID_FILE_ATTRIBUTES,
};
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};

#[path = "windows_trash.rs"]
mod trash;
pub(super) use trash::{open_apps, open_trash, recycle, restore};

/// Query the current process token. Failure never implies ordinary privileges.
pub fn elevated() -> io::Result<bool> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess is borrowed. Only a successful call owns a token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the fresh token handle is released exactly once.
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: info has the exact size and alignment required by TokenElevation.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.TokenIsElevated != 0)
}

/// SQLite must never write into a second name for an unrelated file.
pub fn verify_state_file(path: &Path) -> io::Result<()> {
    let file = open(&local_path(path)?)?;
    let (flags, _) = attributes_and_mtime(&file)?;
    if excluded(flags) || flags & FILE_ATTRIBUTE_DIRECTORY != 0 || sizes(&file)?.NumberOfLinks != 1
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub(super) struct Volume {
    serial: u64,
    root: PathBuf,
    // Hold the selected path's ancestors without delete sharing during traversal.
    _ancestors: Vec<File>,
}

fn excluded(attributes: u32) -> bool {
    const SKIP: u32 = FILE_ATTRIBUTE_DEVICE
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    attributes & SKIP != 0
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)
}

// A full GetFileInformationByHandle also asks for a legacy file ID and sizes.
// We already request the 128-bit ID and FILE_STANDARD_INFO separately.
fn attributes_and_mtime(file: &File) -> io::Result<(u32, u64)> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: file remains open and FileBasicInfo writes FILE_BASIC_INFO.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        let meta = file.metadata()?;
        return Ok((meta.file_attributes(), meta.last_write_time()));
    }
    Ok((info.FileAttributes, info.LastWriteTime as u64))
}

fn identity(file: &File) -> io::Result<FILE_ID_INFO> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the handle is open and FileIdInfo writes exactly FILE_ID_INFO.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if id.FileId.Identifier == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing file identity",
        ));
    }
    Ok(id)
}

fn sizes(file: &File) -> io::Result<FILE_STANDARD_INFO> {
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: the handle is open and FileStandardInfo writes FILE_STANDARD_INFO.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            (&raw mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.DeletePending || info.EndOfFile < 0 || info.AllocationSize < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unstable file metadata",
        ));
    }
    Ok(info)
}

fn local_path(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let unsupported = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "select a directory on a local disk",
        )
    };
    let Some(Component::Prefix(prefix)) = absolute.components().next() else {
        return Err(unsupported());
    };
    let path = match prefix.kind() {
        Prefix::Disk(_) => {
            // Preserve child names (including trailing spaces) in subsequent opens.
            let mut verbatim = std::ffi::OsString::from(r"\\?\");
            verbatim.push(&absolute);
            PathBuf::from(verbatim)
        }
        Prefix::VerbatimDisk(_) => absolute,
        _ => return Err(unsupported()),
    };
    let root = path.ancestors().last().ok_or_else(unsupported)?;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: wide is NUL-terminated and valid throughout the call.
    if !matches!(
        unsafe { GetDriveTypeW(wide.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(unsupported());
    }
    Ok(path)
}

// GetFileAttributesW reports the link's own flags. It is only a prefilter:
// every accepted directory is opened and its handle is checked again.
fn directory_attributes(path: &Path) -> io::Result<u32> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    if wide[..wide.len() - 1].contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: wide is NUL-terminated and valid throughout the call.
    let flags = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if flags == INVALID_FILE_ATTRIBUTES {
        return Ok(fs::symlink_metadata(path)?.file_attributes());
    }
    Ok(flags)
}

fn open_directory(path: &Path) -> io::Result<File> {
    if excluded(directory_attributes(path)?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "scan root contains a reparse point or offline entry",
        ));
    }
    let file = open(path)?;
    let (flags, _) = attributes_and_mtime(&file)?;
    if flags & FILE_ATTRIBUTE_DIRECTORY == 0 || excluded(flags) {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "expected a local directory",
        ));
    }
    Ok(file)
}

pub(super) fn open_root(root: &Path) -> io::Result<Volume> {
    let path = local_path(root)?;
    let mut ancestors = Vec::new();
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        ancestors.push(open_directory(part)?);
    }
    let serial = identity(ancestors.last().ok_or(io::ErrorKind::InvalidInput)?)?.VolumeSerialNumber;
    Ok(Volume {
        serial,
        root: path,
        _ancestors: ancestors,
    })
}

impl Volume {
    pub(super) fn root_id(&self) -> io::Result<u128> {
        let handle = self._ancestors.last().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(u128::from_le_bytes(identity(handle)?.FileId.Identifier))
    }

    pub(super) fn file_id(&self, path: &Path) -> io::Result<u128> {
        let handle = open(&local_path(path)?)?;
        let meta = handle.metadata()?;
        let id = identity(&handle)?;
        if !meta.is_file()
            || excluded(meta.file_attributes())
            || id.VolumeSerialNumber != self.serial
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(u128::from_le_bytes(id.FileId.Identifier))
    }

    pub(super) fn open_verified(&self, _directory: &Directory, node: &Node) -> io::Result<File> {
        let path = local_path(&node.path)?;
        if excluded(fs::symlink_metadata(&path)?.file_attributes()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
            .open(path)?;
        let meta = file.metadata()?;
        let id = identity(&file)?;
        if excluded(meta.file_attributes())
            || !meta.is_file()
            || id.VolumeSerialNumber != self.serial
            || u128::from_le_bytes(id.FileId.Identifier) != node.id
            || sizes(&file)?.NumberOfLinks != 1
            || meta.len() != node.logical
            || (meta.last_write_time() / 10_000_000) as i64 - 11_644_473_600 != node.modified
        {
            return Err(io::Error::other("file changed since scan"));
        }
        Ok(file)
    }

    pub(super) fn space(&self) -> io::Result<Space> {
        let path: Vec<u16> = self.root.as_os_str().encode_wide().chain([0]).collect();
        let (mut total, mut free) = (0, 0);
        // SAFETY: path is NUL-terminated and both u64 output pointers are valid.
        if unsafe {
            GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut())
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Space {
            total,
            free,
            id: format!("windows:{:016x}", self.serial),
        })
    }

    pub(super) fn directory(&self, path: &Path, expected: Option<u128>) -> io::Result<Directory> {
        let path = local_path(path)?;
        let mut parents = Vec::new();
        let mut child = path
            .ancestors()
            .take_while(|p| *p != self.root)
            .collect::<Vec<_>>();
        if !path.starts_with(&self.root) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        while let Some(part) = child.pop() {
            parents.push(open_directory(part)?);
        }
        let handle = match parents.pop() {
            Some(file) => file,
            None => self
                ._ancestors
                .last()
                .ok_or(io::ErrorKind::InvalidInput)?
                .try_clone()?,
        };
        let id = identity(&handle)?;
        if id.VolumeSerialNumber != self.serial
            || expected.is_some_and(|actual| actual != u128::from_le_bytes(id.FileId.Identifier))
        {
            return Err(io::Error::other("directory changed while scanning"));
        }
        let entries = fs::read_dir(path)?;
        Ok(Directory {
            entries,
            handle,
            _parents: parents,
        })
    }

    pub(super) fn inspect(
        &self,
        _parent: &File,
        entry: fs::DirEntry,
        path: PathBuf,
    ) -> io::Result<Option<Node>> {
        if excluded(entry.metadata()?.file_attributes()) {
            return Ok(None);
        }
        // entry.path() is verbatim. The public index uses the caller's native
        // absolute prefix so paths compare with ordinary user-selected roots.
        let handle = open(&entry.path())?;
        let (flags, last_write) = attributes_and_mtime(&handle)?;
        if excluded(flags) {
            return Ok(None);
        }
        let is_dir = flags & FILE_ATTRIBUTE_DIRECTORY != 0;
        let id = identity(&handle)?;
        if id.VolumeSerialNumber != self.serial {
            return Ok(None);
        }
        let sizes = sizes(&handle)?;
        if sizes.NumberOfLinks == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing link count",
            ));
        }
        Ok(Some(Node {
            path,
            is_dir,
            id: u128::from_le_bytes(id.FileId.Identifier),
            logical: if is_dir { 0 } else { sizes.EndOfFile as u64 },
            bytes: if is_dir {
                0
            } else {
                sizes.AllocationSize as u64
            },
            // FILETIME counts 100 ns periods from 1601-01-01 UTC.
            modified: (last_write / 10_000_000) as i64 - 11_644_473_600,
            links: u64::from(sizes.NumberOfLinks),
            incomplete: false,
        }))
    }
}

/// Local fixed and removable volumes with drive letters. Omit unavailable media.
pub fn volumes() -> Vec<PathBuf> {
    // SAFETY: GetLogicalDrives takes no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", char::from(b'A' + i))))
        .filter(|p| open_root(p).and_then(|v| v.space()).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;

    #[test]
    fn reparse_and_recall_flags_exclude_files_and_directories() {
        assert!(!excluded(FILE_ATTRIBUTE_DIRECTORY));
        for flag in [
            FILE_ATTRIBUTE_DEVICE,
            FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            assert!(excluded(flag));
            assert!(excluded(flag | FILE_ATTRIBUTE_DIRECTORY));
        }
    }

    #[test]
    fn scan_matches_full_handle_metadata_for_each_native_name() {
        let fixture = Fixture::new();
        let root = local_path(&fixture.0).unwrap();
        let data = root.join("中文 🦀.bin");
        fs::write(&data, [1; 8193]).unwrap();
        fs::hard_link(&data, root.join("alias")).unwrap();
        fs::write(root.join("empty"), []).unwrap();
        fs::create_dir(root.join("nested")).unwrap();

        let volume = open_root(&fixture.0).unwrap();
        let dir = volume.directory(&fixture.0, None).unwrap();
        let mut checked = 0;
        for entry in dir.entries {
            let entry = entry.unwrap();
            let path = fixture.0.join(entry.file_name());
            let file = open(&entry.path()).unwrap();
            let meta = file.metadata().unwrap();
            let sizes = sizes(&file).unwrap();
            assert_eq!(
                attributes_and_mtime(&file).unwrap(),
                (meta.file_attributes(), meta.last_write_time())
            );
            let expected = Node {
                path: path.clone(),
                is_dir: meta.is_dir(),
                id: u128::from_le_bytes(identity(&file).unwrap().FileId.Identifier),
                logical: if meta.is_dir() { 0 } else { meta.len() },
                bytes: if meta.is_dir() {
                    0
                } else {
                    sizes.AllocationSize as u64
                },
                modified: (meta.last_write_time() / 10_000_000) as i64 - 11_644_473_600,
                links: u64::from(sizes.NumberOfLinks),
                incomplete: false,
            };
            assert_eq!(
                volume.inspect(&dir.handle, entry, path).unwrap(),
                Some(expected)
            );
            checked += 1;
        }
        assert_eq!(checked, 4);
    }

    #[test]
    fn directory_prefilter_cannot_authorize_a_same_name_replacement() {
        let fixture = Fixture::new();
        let path = fixture.0.join("dir");
        fs::create_dir(&path).unwrap();
        let volume = open_root(&fixture.0).unwrap();
        let id = u128::from_le_bytes(identity(&open(&path).unwrap()).unwrap().FileId.Identifier);
        assert!(volume.directory(&path, Some(id)).is_ok());
        fs::rename(&path, fixture.0.join("before")).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(volume.directory(&path, Some(id)).is_err());
        assert!(directory_attributes(&fixture.0.join("dir\0suffix")).is_err());
    }
}
