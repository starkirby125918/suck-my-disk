//! Path and source-control policy shared by recognition and execution.
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

pub fn denied(path: &Path) -> bool {
    if !path.is_absolute()
        || path.parent().is_none()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return true;
    }
    if let Some(base) = directories::BaseDirs::new() {
        let home = base.home_dir();
        if path == home
            || home.starts_with(path)
            || [
                ".config",
                ".cache",
                ".local",
                "AppData",
                "Library",
                "Applications",
            ]
            .iter()
            .any(|d| path == home.join(d))
        {
            return true;
        }
    }
    if [
        "/bin", "/boot", "/dev", "/etc", "/proc", "/sbin", "/sys", "/usr", "/lib", "/lib64",
        "/var/lib", "/System", "/Library", "/run",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
    {
        return true;
    }
    path.components().any(|c| match c {
        Component::Normal(s) => {
            let n = s.to_string_lossy().to_lowercase();
            matches!(
                n.as_str(),
                ".git"
                    | ".ssh"
                    | ".gnupg"
                    | ".aws"
                    | ".dsh"
                    | ".kube"
                    | ".password-store"
                    | ".pki"
                    | ".trash"
                    | "smd-port"
                    | "$recycle.bin"
                    | "onedrive"
                    | "dropbox"
                    | "icloud drive"
                    | "google drive"
                    | "windows"
                    | "system32"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "system volume information"
                    | "keychains"
                    | "cloudstorage"
                    | "mobile documents"
                    | "mail"
                    | "messages"
            ) || n.starts_with("onedrive - ")
                || n.starts_with(".trash-")
                || matches!(
                    n.rsplit('.').next(),
                    Some(
                        "photoslibrary"
                            | "musiclibrary"
                            | "tvlibrary"
                            | "imovielibrary"
                            | "fcpbundle"
                    )
                )
                || (cfg!(windows) && (n.ends_with(['.', ' ']) || n.contains(':')))
        }
        Component::ParentDir | Component::CurDir => true,
        _ => false,
    })
}

fn repo(path: &Path) -> Result<Option<&Path>, ()> {
    for dir in path.ancestors().skip(1) {
        match dir.join(".git").try_exists() {
            Ok(false) => continue,
            Ok(true) => return Ok(Some(dir)),
            Err(_) => return Err(()),
        }
    }
    Ok(None)
}

/// Git for Windows can be installed on a non-system volume. Use the
/// installer's registered directory, never search the scanned tree or cwd.
#[cfg(windows)]
fn installed_git() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };
    let key: Vec<u16> = r"SOFTWARE\GitForWindows"
        .encode_utf16()
        .chain([0])
        .collect();
    let value: Vec<u16> = "InstallPath".encode_utf16().chain([0]).collect();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut data = [0u16; 2048];
        let mut bytes = size_of_val(&data) as u32;
        // SAFETY: both names are terminated. Capacity is measured in bytes.
        let rc = unsafe {
            RegGetValueW(
                hive,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc == 0 && bytes >= 4 {
            let p = PathBuf::from(std::ffi::OsString::from_wide(
                &data[..bytes as usize / 2 - 1],
            ))
            .join("cmd/git.exe");
            if p.is_absolute() && p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn git(root: &Path) -> Option<Command> {
    #[cfg(windows)]
    let exe = ["ProgramFiles", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|d| {
            [
                PathBuf::from(&d).join("Git/cmd/git.exe"),
                PathBuf::from(d).join("Programs/Git/cmd/git.exe"),
            ]
        })
        .find(|p| p.is_file())
        .or_else(installed_git)?;
    #[cfg(target_os = "linux")]
    let exe = PathBuf::from("/usr/bin/git");
    if exe.starts_with(root) {
        return None;
    }
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(cmd)
}

pub fn git_tracked(path: &Path) -> bool {
    let root = match repo(path) {
        Ok(None) => return false,
        Ok(Some(r)) => r,
        Err(_) => return true,
    };
    let Some(mut cmd) = git(root) else {
        return true;
    };
    let Ok(rel) = path.strip_prefix(root) else {
        return true;
    };
    // Errors must never be interpreted as permission to remove a file.
    !matches!(cmd.args(["--literal-pathspecs","ls-files","--error-unmatch","--"]).arg(rel).status(),Ok(s) if s.code()==Some(1))
}

pub fn git_ignored(path: &Path) -> bool {
    let Ok(Some(root)) = repo(path) else {
        return false;
    };
    let Some(mut cmd) = git(root) else {
        return false;
    };
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    !rel.to_string_lossy().starts_with(':')
        && cmd
            .args(["check-ignore", "-q", "--"])
            .arg(rel)
            .status()
            .is_ok_and(|s| s.success())
}
