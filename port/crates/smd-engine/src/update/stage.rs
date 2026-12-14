use super::*;
use std::{fs::File, io::Write};

#[derive(Debug, Serialize)]
pub struct StagedUpdate {
    pub update: CheckedUpdate,
    pub directory: PathBuf,
    #[serde(skip)]
    identity: (String, u128),
    #[serde(skip)]
    digests: BTreeMap<String, String>,
}

fn absent(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err("Staging destination already exists or is inaccessible".into()),
    }
}

// Linux holds the parent open and addresses that exact directory. Windows
// denies delete sharing on the ancestor chain during publication.
pub(super) struct Parent {
    pub(super) path: PathBuf,
    _handles: Vec<File>,
}

impl Parent {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() || path.parent().is_none() {
            return Err("Expected a private staging parent".into());
        }
        smd_platform::fingerprint(path).map_err(io_error)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let handle = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)
                .map_err(io_error)?;
            let meta = handle.metadata().map_err(io_error)?;
            // SAFETY: geteuid takes no arguments and has no preconditions.
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
                return Err(
                    "Choose a user-owned staging parent without group or public write access"
                        .into(),
                );
            }
            let path = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
            Ok(Self {
                path,
                _handles: vec![handle],
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
                FILE_SHARE_WRITE,
            };
            let mut handles = Vec::new();
            let dirs = path.ancestors().collect::<Vec<_>>();
            for dir in dirs.iter().rev() {
                let file = OpenOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(dir)
                    .map_err(io_error)?;
                let meta = file.metadata().map_err(io_error)?;
                if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err("Staging parent is redirected".into());
                }
                handles.push(file);
            }
            Ok(Self {
                path: path.to_owned(),
                _handles: handles,
            })
        }
    }
}

#[cfg(target_os = "linux")]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: the names are NUL-terminated for the duration of the syscall.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    // SAFETY: both buffers are NUL-terminated and valid for the entire call.
    let rc =
        unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(from.as_ptr(), to.as_ptr()) };
    if rc == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Publish only a completely verified, fresh directory. No installed path is
/// ever changed, no executable is launched and no Unix execute bit is added.
pub fn stage(
    bundle: &Path,
    trusted_key_hex: Option<&str>,
    gui: bool,
    destination: &Path,
) -> Result<StagedUpdate, String> {
    let (update, files) = verify(bundle, trusted_key_hex, gui)?;
    publish_verified(bundle, destination, update, files)
}

/// The native dialog reviews the previous check. Verify the bundle again
/// and stage those exact bytes only if the displayed release is unchanged.
pub fn stage_checked(
    bundle: &Path,
    trusted_key_hex: Option<&str>,
    gui: bool,
    destination: &Path,
    expected: &CheckedUpdate,
) -> Result<StagedUpdate, String> {
    let (update, files) = verify(bundle, trusted_key_hex, gui)?;
    if &update != expected {
        return Err("Update changed. Verify again / 更新包已变化，请重新验证".into());
    }
    publish_verified(bundle, destination, update, files)
}

fn publish_verified(
    bundle: &Path,
    destination: &Path,
    update: CheckedUpdate,
    files: Files,
) -> Result<StagedUpdate, String> {
    let Published {
        directory,
        identity,
        digests,
    } = publish_files(bundle, destination, files)?;
    Ok(StagedUpdate {
        update,
        directory,
        identity,
        digests,
    })
}

pub(super) struct Published {
    directory: PathBuf,
    identity: (String, u128),
    digests: BTreeMap<String, String>,
}

// The draft builder and signed staging share the same no-overwrite publication.
// Only signed staging may produce a StagedUpdate.
pub(super) fn publish_files(
    bundle: &Path,
    destination: &Path,
    files: Files,
) -> Result<Published, String> {
    let directory = std::path::absolute(destination).map_err(io_error)?;
    let parent = directory.parent().ok_or("Missing staging parent")?;
    let name = directory
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid staging directory name")?;
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, ':' | '/' | '\\'))
        || name.ends_with(['.', ' '])
        || crate::guard::denied(&directory)
    {
        return Err("Unsafe staging directory".into());
    }
    let source = std::path::absolute(bundle).map_err(io_error)?;
    if directory.starts_with(&source) {
        return Err("Choose a destination outside the release bundle".into());
    }
    let base = Parent::open(parent)?;
    let target = base.path.join(name);
    absent(&target)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".smd-stage-");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = builder.tempdir_in(&base.path).map_err(io_error)?;
    let mut digests = BTreeMap::new();
    for (name, bytes) in files {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(stage.path().join(&name))
            .map_err(io_error)?;
        file.write_all(&bytes).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        digests.insert(name, sha256(&bytes));
    }
    let temp = parent.join(
        stage
            .path()
            .file_name()
            .ok_or("Missing temporary directory")?,
    );
    let identity = smd_platform::fingerprint(&temp).map_err(io_error)?;
    publish(stage.path(), &target).map_err(io_error)?;
    // The temporary path no longer names our files. Never remove a replacement.
    let _ = stage.keep();
    Ok(Published {
        directory,
        identity,
        digests,
    })
}

/// Withdraw this exact staged directory. Preserve its contents for inspection
/// and leave the installed software and all unrelated files untouched.
pub fn rollback(staged: &StagedUpdate) -> Result<PathBuf, String> {
    let dir = &staged.directory;
    let parent = dir.parent().ok_or("Missing staging parent")?;
    let base = Parent::open(parent)?;
    if smd_platform::fingerprint(dir).map_err(io_error)? != staged.identity
        || fs::read_dir(dir).map_err(io_error)?.count() != staged.digests.len()
    {
        return Err("The staged directory changed".into());
    }
    for (name, expected) in &staged.digests {
        if sha256(&read(&dir.join(name), MAX_EXPANDED)?) != *expected {
            return Err("Staged files were modified".into());
        }
    }
    let archived = format!(".smd-withdrawn-{}", uuid::Uuid::new_v4());
    let from = base
        .path
        .join(dir.file_name().ok_or("Missing staged directory")?);
    publish(&from, &base.path.join(&archived)).map_err(io_error)?;
    Ok(parent.join(archived))
}
