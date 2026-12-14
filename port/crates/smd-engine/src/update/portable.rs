//! Linux user-owned portable binaries only. Keep the old executable adjacent
//! to the new one and never write to a distribution-managed installation.
use super::{io_error, stage::Parent, transport::active};
use std::{
    ffi::CString,
    fs::{self, File, Metadata},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::Path,
    sync::atomic::AtomicBool,
};

const REFUSE: &str =
    "Expected a private user-owned portable installation / 仅能替换当前用户拥有的独立便携程序";

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

fn acceptable(m: &Metadata, uid: u32) -> bool {
    m.is_file()
        && m.uid() == uid
        && m.nlink() == 1
        && m.mode() & 0o6022 == 0
        && m.mode() & 0o100 != 0
}

fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both NUL-terminated names are under the pinned parent
    // descriptor. Unsupported filesystems must fail without a copy fallback.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn apply(name: &str, data: &[u8], cancel: &AtomicBool) -> Result<(), String> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return Err(REFUSE.into());
    }
    let exe = std::env::current_exe().map_err(io_error)?;
    if exe.file_name().and_then(|n| n.to_str()) != Some(name)
        || crate::guard::denied(&exe)
        || ["/usr", "/opt", "/bin", "/sbin", "/snap", "/app"]
            .iter()
            .any(|p| exe.starts_with(p))
    {
        return Err(REFUSE.into());
    }
    let running = fs::metadata("/proc/self/exe").map_err(io_error)?;
    replace(&exe, &running, data, cancel, |path| {
        fs::read(path).is_ok_and(|bytes| bytes == data)
    })
}

fn replace(
    exe: &Path,
    running: &Metadata,
    data: &[u8],
    cancel: &AtomicBool,
    verify: impl FnOnce(&Path) -> bool,
) -> Result<(), String> {
    active(cancel)?;
    let parent = Parent::open(exe.parent().ok_or(REFUSE)?)?;
    let dir = File::open(&parent.path).map_err(io_error)?;
    let dest = parent.path.join(exe.file_name().ok_or(REFUSE)?);
    let old = fs::symlink_metadata(&dest).map_err(io_error)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !acceptable(&old, uid) || !same(&old, running) {
        return Err(REFUSE.into());
    }
    let prefix = format!(
        "{}.previous-{}-",
        exe.file_name().unwrap().to_string_lossy(),
        env!("CARGO_PKG_VERSION")
    );
    let mut tmp = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(&parent.path)
        .map_err(io_error)?;
    tmp.write_all(data).map_err(io_error)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(old.mode() & 0o755))
        .map_err(io_error)?;
    tmp.as_file().sync_all().map_err(io_error)?;
    let new = tmp.as_file().metadata().map_err(io_error)?;
    let valid = |path: &Path, expected: &Metadata| {
        fs::symlink_metadata(path).is_ok_and(|m| same(&m, expected) && acceptable(&m, uid))
    };
    if !valid(&dest, &old) || !valid(tmp.path(), &new) {
        return Err(REFUSE.into());
    }
    active(cancel)?;
    exchange(tmp.path(), &dest).map_err(io_error)?;
    // After the swap tmp names the *old* program. Never remove that backup.
    let (handle, backup) = tmp
        .keep()
        .map_err(|_| "Check the installation and backup / 请核对程序与备份")?;
    drop(handle);
    if valid(&dest, &new) && valid(&backup, &old) && verify(&dest) && dir.sync_all().is_ok() {
        return Ok(());
    }
    if valid(&dest, &new) && valid(&backup, &old) && exchange(&dest, &backup).is_ok() {
        dir.sync_all().map_err(io_error)?;
        return Err(
            "Installation failed verification. Previous program restored / 校验失败，已恢复旧程序"
                .into(),
        );
    }
    Err("Installation changed. Inspect the previous copy before retrying / 程序身份变化，请核对备份".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atomic_exchange_keeps_old_bytes_and_rolls_back_failed_postcheck() {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("smd");
            fs::write(&path, b"old").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            let before = fs::metadata(&path).unwrap();
            let result = replace(
                &path,
                &before,
                b"synthetic",
                &AtomicBool::new(false),
                |_| !fail,
            );
            assert_eq!(result.is_err(), fail);
            assert_eq!(
                fs::read(&path).unwrap(),
                if fail {
                    b"old".as_slice()
                } else {
                    b"synthetic".as_slice()
                }
            );
            let backup = fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p != &path)
                .unwrap();
            assert_eq!(
                fs::read(&backup).unwrap(),
                if fail {
                    b"synthetic".as_slice()
                } else {
                    b"old".as_slice()
                }
            );
            if !fail {
                assert!(
                    replace(&path, &before, b"stale", &AtomicBool::new(false), |_| true).is_err()
                );
            }
        }
    }
    #[test]
    fn refusal_and_cancel_leave_the_running_name_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("smd");
        fs::write(&path, b"keep").unwrap();
        let attempt = |cancel| {
            replace(
                &path,
                &fs::metadata(&path).unwrap(),
                b"x",
                &AtomicBool::new(cancel),
                |_| true,
            )
        };
        for mode in [0o755, 0o777, 0o4755, 0o644] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(attempt(mode == 0o755).is_err());
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        fs::hard_link(&path, dir.path().join("second")).unwrap();
        assert!(attempt(false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep");
    }
}
