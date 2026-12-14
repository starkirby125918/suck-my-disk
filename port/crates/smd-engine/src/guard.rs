//! Path and source-control policy shared by recognition and execution.
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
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
fn installed_git(machine_only: bool) -> Option<PathBuf> {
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
        if machine_only && hive == HKEY_CURRENT_USER {
            continue;
        }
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
    let exe = if smd_platform::elevated().ok()? {
        // Never elevate a user-selected binary from the environment or HKCU.
        let path = installed_git(true)?;
        smd_platform::fingerprint(&path).ok()?;
        path
    } else {
        ["ProgramFiles", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .flat_map(|d| {
                [
                    PathBuf::from(&d).join("Git/cmd/git.exe"),
                    PathBuf::from(d).join("Programs/Git/cmd/git.exe"),
                ]
            })
            .find(|p| p.is_file())
            .or_else(|| installed_git(false))?
    };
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
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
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

// A batch is only a fast proof that *all* paths pass. In particular a single
// tracked descendant prevents accepting the batch. Never infer per-path
// results by parsing Git names with case folding, quoting or prefix matching.
fn batch_clear(root: &Path, paths: &[&Path], ignored: bool) -> Option<bool> {
    let mut files = git(root)?;
    files.args(["--literal-pathspecs", "ls-files", "--cached", "-z", "--"]);
    let mut input = Vec::new();
    for path in paths {
        let rel = path.strip_prefix(root).ok()?;
        let name = rel.to_str()?;
        if name.is_empty() || (ignored && name.starts_with(':')) {
            return None;
        }
        files.arg(rel);
        #[cfg(windows)]
        let name = name.replace('\\', "/");
        input.extend_from_slice(name.as_bytes());
        input.push(0);
        // Bound both the Windows command line and the one-shot stdin write.
        if input.len() > 2048 {
            return None;
        }
    }
    if ignored {
        let mut child = git(root)?
            .args(["check-ignore", "--stdin", "-z"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let written = child.stdin.take()?.write_all(&input);
        let result = child.wait_with_output().ok()?;
        if written.is_err() || !result.status.success() || result.stdout != input {
            return None;
        }
    }
    // Drain even very large tracked trees in constant space.
    let mut child = files.stdout(Stdio::piped()).spawn().ok()?;
    let bytes = io::copy(&mut child.stdout.take()?, &mut io::sink());
    let status = child.wait().ok()?;
    Some(status.success() && bytes.ok()? == 0)
}

/// For one recognition pass only. Execution always calls the live single-path
/// checks. Mixed, oversized, unrepresentable and failed batches fall back to
/// those same checks, which deny on Git errors.
pub(crate) fn untracked<'a>(
    paths: impl Iterator<Item = &'a Path>,
    ignored: bool,
) -> HashSet<&'a Path> {
    let mut clear = HashSet::new();
    let mut groups = HashMap::<&Path, Vec<&Path>>::new();
    for path in paths {
        match repo(path) {
            Ok(None) if !ignored => {
                clear.insert(path);
            }
            Ok(Some(root)) => groups.entry(root).or_default().push(path),
            _ => {}
        }
    }
    for (root, candidates) in groups {
        for chunk in candidates.chunks(24) {
            if chunk.len() > 1 && batch_clear(root, chunk, ignored) == Some(true) {
                clear.extend(chunk.iter().copied());
            } else {
                clear.extend(
                    chunk
                        .iter()
                        .copied()
                        .filter(|path| (!ignored || git_ignored(path)) && !git_tracked(path)),
                );
            }
        }
    }
    clear
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn git_batches_match_single_path_checks_and_never_reuse_old_results() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("repo");
        let paths = ["-demo/build", "中文 [1]/build", "other/build"].map(|p| root.join(p));
        let batch = paths.each_ref().map(|p| p.as_path());
        for dir in batch {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("source"), "keep").unwrap();
        }
        fs::write(root.join(".gitignore"), "build/\n").unwrap();
        let command = |args: &[&str]| {
            git(&root)?
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .args(args)
                .status()
                .ok()
        };
        if let Some(status) = command(&["init", "--quiet", "--template="]) {
            assert!(status.success());
            assert_eq!(batch_clear(&root, &batch, true), Some(true));
            assert_eq!(untracked(batch.into_iter(), true), HashSet::from(batch));
            assert!(
                command(&[
                    "--literal-pathspecs",
                    "add",
                    "-f",
                    "--",
                    "中文 [1]/build/source"
                ])
                .unwrap()
                .success()
            );
            assert!(git_tracked(batch[1]));
            assert_ne!(batch_clear(&root, &batch, false), Some(true));
            for ignored in [true, false] {
                let expected: HashSet<_> = batch
                    .into_iter()
                    .filter(|p| (!ignored || git_ignored(p)) && !git_tracked(p))
                    .collect();
                assert_eq!(expected, HashSet::from([batch[0], batch[2]]));
                assert_eq!(untracked(batch.into_iter(), ignored), expected);
            }
            fs::write(root.join(".gitignore"), "other/build/\n").unwrap();
            assert_eq!(
                untracked(batch.into_iter(), true),
                HashSet::from([batch[2]])
            );
        } else {
            fs::create_dir(root.join(".git")).unwrap();
        }
        fs::write(root.join(".git/index"), "corrupt").unwrap();
        assert!(untracked(batch.into_iter(), true).is_empty());
        assert!(untracked(batch.into_iter(), false).is_empty());
    }
}
