use super::{Directory, Entry};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileIdInfo, FileStandardInfo,
    GetDriveTypeW, GetFileInformationByHandleEx,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

pub(super) struct Volume {
    serial: u64,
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
            "select a directory on a local fixed disk",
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
    if unsafe { GetDriveTypeW(wide.as_ptr()) } != DRIVE_FIXED {
        return Err(unsupported());
    }
    Ok(path)
}

pub(super) fn open_root(root: &Path) -> io::Result<(Volume, Directory)> {
    let path = local_path(root)?;
    let mut ancestors = Vec::new();
    let components = path.ancestors().collect::<Vec<_>>();
    for &part in components.iter().rev() {
        if excluded(fs::symlink_metadata(part)?.file_attributes()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "scan root contains a reparse point or offline entry",
            ));
        }
        let file = open(part)?;
        let meta = file.metadata()?;
        if !meta.is_dir() || excluded(meta.file_attributes()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a local directory",
            ));
        }
        ancestors.push(file);
    }
    let handle = ancestors.pop().ok_or(io::ErrorKind::InvalidInput)?;
    let volume = Volume {
        serial: identity(&handle)?.VolumeSerialNumber,
        _ancestors: ancestors,
    };
    let entries = fs::read_dir(path)?;
    Ok((volume, Directory { entries, handle }))
}

impl Volume {
    pub(super) fn inspect(&self, _parent: &File, entry: fs::DirEntry) -> io::Result<Entry> {
        if excluded(entry.metadata()?.file_attributes()) {
            return Ok(Entry::Skip);
        }
        let path = entry.path();
        let handle = open(&path)?;
        let meta = handle.metadata()?;
        if excluded(meta.file_attributes()) {
            return Ok(Entry::Skip);
        }
        let id = identity(&handle)?;
        if id.VolumeSerialNumber != self.serial {
            return Ok(Entry::Skip);
        }
        if meta.is_dir() {
            let entries = fs::read_dir(path)?;
            return Ok(Entry::Directory(Box::new(Directory { entries, handle })));
        }
        if !meta.is_file() {
            return Ok(Entry::Skip);
        }
        let sizes = sizes(&handle)?;
        Ok(Entry::File {
            id: u128::from_le_bytes(id.FileId.Identifier),
            logical: sizes.EndOfFile as u64,
            allocated: sizes.AllocationSize as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;

    #[test]
    fn reparse_and_recall_flags_exclude_files_and_directories() {
        assert!(!excluded(FILE_ATTRIBUTE_DIRECTORY));
        for flag in [
            FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            assert!(excluded(flag));
            assert!(excluded(flag | FILE_ATTRIBUTE_DIRECTORY));
        }
    }
}
