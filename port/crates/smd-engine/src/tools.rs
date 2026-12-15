//! Only fixed, native cache commands with a verifiable write boundary can run.
//! A saved report never supplies an executable path, environment or working directory.
use crate::model::Item;
use std::{path::Path, sync::atomic::AtomicBool};

/// Metadata only. Listing candidates must not launch tools or create projects.
pub(crate) fn available(item: &Item, root: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        if item.id.starts_with("flatpak:uninstall:") {
            return linux::flatpak::available(item, root);
        }
        linux::available(item, root)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (item, root);
        false
    }
}

/// Capture a fingerprint for a preview. A failure leaves the item unavailable.
pub fn check(item: &Item, root: &Path) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        if item.id.starts_with("flatpak:uninstall:") {
            return linux::flatpak::prepare(item, root, &AtomicBool::new(false))
                .map(|job| job.digest);
        }
        linux::prepare(item, root, &AtomicBool::new(false)).map(|job| job.digest)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (item, root);
        Err("External tools require a verified filesystem sandbox".into())
    }
}

/// Repeat the probe and compare object identities immediately before execution.
pub fn run(item: &Item, root: &Path, expected: &str, cancel: &AtomicBool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if item.id.starts_with("flatpak:uninstall:") {
            let job = linux::flatpak::prepare(item, root, cancel)?;
            return dispatch(&job.digest, expected, cancel, || job.invoke(cancel));
        }
        let job = linux::prepare(item, root, cancel)?;
        dispatch(&job.digest, expected, cancel, || {
            job.invoke(false, cancel).map(|_| ())
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (item, root, expected, cancel);
        Err("External tools require a verified filesystem sandbox".into())
    }
}

#[cfg(any(target_os = "linux", test))]
fn dispatch(
    current: &str,
    expected: &str,
    cancel: &AtomicBool,
    execute: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if expected.is_empty() || current != expected {
        return Err("The cache or tool changed after preview".into());
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    execute()
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Bun,
    UvClean,
    UvPrune,
}

#[cfg(any(target_os = "linux", test))]
impl Tool {
    fn from_item(item: &Item) -> Result<Self, String> {
        use crate::model::{Action, Tier};
        if item.tier != Tier::Regenerable {
            return Err("Invalid cleanup tier".into());
        }
        let action = match &item.action {
            Action::Compound { actions }
                if item.id == "uv:combo"
                    && actions.len() > 1
                    && actions[1..]
                        .iter()
                        .all(|a| matches!(a, Action::Delete { .. })) =>
            {
                &actions[0]
            }
            other => other,
        };
        let Action::Command { argv, cwd: None } = action else {
            return Err("Unsupported tool action".into());
        };
        match (
            item.id.as_str(),
            argv.iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice(),
        ) {
            ("cache:bun", ["bun", "pm", "cache", "rm"]) => Ok(Self::Bun),
            ("uv:prune", ["uv", "cache", "prune"]) => Ok(Self::UvPrune),
            ("uv:clean" | "uv:combo", ["uv", "cache", "clean"]) => Ok(Self::UvClean),
            _ => Err("This command has no trusted native adapter".into()),
        }
    }

    fn verify_target(
        self,
        item: &Item,
        root: &Path,
        folder: &Path,
        volume: &str,
        id: u128,
    ) -> Result<(), String> {
        let kind = if self == Self::Bun {
            "bunCache"
        } else {
            "toolCache"
        };
        let expected = serde_json::json!({(kind):{"path":folder.to_str(),"real":folder.to_str(),
            "folder":{"volume":volume,"id":format!("{id:032x}")}}});
        if folder.to_str().is_none()
            || folder.to_str() != item.path.as_deref()
            || !root.is_absolute()
            || !folder.starts_with(root)
            || folder == root
            || item.target.as_ref() != Some(&expected)
        {
            return Err(
                "The cache directory, volume or recorded identity no longer matches".into(),
            );
        }
        Ok(())
    }

    fn validate_answer(self, text: &[u8], target: &Path) -> Result<(), String> {
        let path = std::str::from_utf8(text)
            .map_err(|_| "Invalid tool output")?
            .trim_end_matches(['\r', '\n']);
        if path.is_empty() || path.chars().any(char::is_control) || Some(path) != target.to_str() {
            return Err(format!(
                "The {self:?} probe did not confirm the exact cache directory"
            ));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Seek};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    pub(super) struct Job {
        pub(super) digest: String,
        tool: Tool,
        exe: PathBuf,
        folder: PathBuf,
        handle: File,
        project: TempDir,
    }

    fn trusted_binary(tool: Tool, root: &Path) -> Result<PathBuf, String> {
        let name = if tool == Tool::Bun { "bun" } else { "uv" };
        for base in ["/usr/bin", "/usr/local/bin"] {
            let path = Path::new(base).join(name);
            if path.starts_with(root)
                || !path.ancestors().all(|p| {
                    fs::symlink_metadata(p)
                        .is_ok_and(|m| !m.is_symlink() && m.uid() == 0 && m.mode() & 0o022 == 0)
                })
            {
                continue;
            }
            let mut magic = [0u8; 4];
            if path.is_file()
                && File::open(&path)
                    .and_then(|mut f| f.read_exact(&mut magic))
                    .is_ok()
                && &magic == b"\x7fELF"
            {
                return Ok(path);
            }
        }
        Err(format!(
            "No trusted native {name} executable outside the scan"
        ))
    }

    fn error(e: io::Error) -> String {
        e.to_string()
    }

    pub(super) fn available(item: &Item, root: &Path) -> bool {
        let Ok(tool) = Tool::from_item(item) else {
            return false;
        };
        // SAFETY: geteuid takes no arguments and has no preconditions.
        if unsafe { libc::geteuid() } == 0 || Path::new("/tmp").starts_with(root) {
            return false;
        }
        let Some(home) = directories::BaseDirs::new() else {
            return false;
        };
        let folder = home.home_dir().join(if tool == Tool::Bun {
            ".bun/install/cache"
        } else {
            ".cache/uv"
        });
        if item.path.as_deref() != folder.to_str() || !folder.starts_with(root) {
            return false;
        }
        trusted_binary(tool, root).is_ok() && ruleset(None).is_ok()
    }

    pub(super) fn prepare(item: &Item, root: &Path, cancel: &AtomicBool) -> Result<Job, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let tool = Tool::from_item(item)?;
        let home = directories::BaseDirs::new().ok_or("No user home")?;
        let folder = home.home_dir().join(if tool == Tool::Bun {
            ".bun/install/cache"
        } else {
            ".cache/uv"
        });
        if !folder.starts_with(root)
            || crate::guard::denied(&folder)
            || crate::guard::git_tracked(&folder)
            || Path::new("/tmp").starts_with(root)
        {
            return Err("Cache outside the allowed scope or protected".into());
        }
        let (volume, id) = smd_platform::fingerprint(&folder).map_err(error)?;
        tool.verify_target(item, root, &folder, &volume, id)?;
        let exe = trusted_binary(tool, root)?;
        let exe_identity = smd_platform::fingerprint(&exe).map_err(error)?;
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&folder)
            .map_err(error)?;
        let meta = handle.metadata().map_err(error)?;
        // SAFETY: geteuid takes no arguments and has no preconditions.
        let uid = unsafe { libc::geteuid() };
        if uid == 0
            || meta.uid() != uid
            || meta.mode() & 0o022 != 0
            || u128::from(meta.ino()) != id
            || smd_platform::fingerprint(&folder).map_err(error)? != (volume.clone(), id)
        {
            return Err("Cache ownership, identity or permissions changed".into());
        }
        let index = smd_platform::index(&folder, 1, cancel).map_err(error)?;
        if index.volume_id != volume
            || index.summary.skipped != 0
            || index.summary.errors != 0
            || index.entries.iter().any(|n| {
                n.incomplete || (!n.is_dir && n.links != 1) || crate::guard::denied(&n.path)
            })
        {
            return Err("Cache contains unverified, protected or linked entries".into());
        }
        let marker = if tool == Tool::Bun {
            index
                .entries
                .iter()
                .any(|n| !n.is_dir && n.path.ends_with("package.json"))
        } else {
            index
                .entries
                .iter()
                .any(|n| !n.is_dir && n.path == folder.join("CACHEDIR.TAG"))
        };
        if !marker {
            return Err("Cache layout cannot be verified".into());
        }
        let project = tempfile::Builder::new()
            .prefix("smd-tool-")
            .tempdir_in("/tmp")
            .map_err(error)?;
        if project.path().starts_with(root) {
            return Err("Working directory overlaps scan root".into());
        }
        if tool == Tool::Bun {
            fs::write(project.path().join("package.json"), br#"{"private":true}"#)
                .map_err(error)?;
        }
        let mut digest = Sha256::new();
        digest.update(
            serde_json::to_vec(&(item, &exe, exe_identity, &folder, &volume, id))
                .map_err(|e| e.to_string())?,
        );
        for node in &index.entries {
            digest.update(node.path.as_os_str().as_encoded_bytes());
            digest.update([0]);
            digest.update(node.id.to_be_bytes());
            digest.update(node.logical.to_be_bytes());
            digest.update(node.modified.to_be_bytes());
        }
        let mut summary = String::new();
        for b in digest.finalize() {
            use std::fmt::Write;
            write!(summary, "{b:02x}").expect("write to string");
        }
        let job = Job {
            digest: summary,
            tool,
            exe,
            folder,
            handle,
            project,
        };
        let answer = job.invoke(true, cancel)?;
        tool.validate_answer(&answer, &job.folder)?;
        Ok(job)
    }

    // Landlock ABI 3 covers truncate in addition to removal and writes. Without
    // it do not run even a query. Allow no filesystem writes during a query.
    fn ruleset(folder: Option<&File>) -> io::Result<File> {
        const WRITE: u64 = 1 << 1;
        const REMOVE: u64 = (1 << 4) | (1 << 5);
        const MAKE: u64 = (1 << 7) | (1 << 8);
        const TRUNCATE: u64 = 1 << 14;
        const HANDLED: u64 = WRITE | 0x7ff0;
        #[repr(C, packed)]
        struct PathBeneath {
            allowed: u64,
            parent: i32,
        }
        // SAFETY: the v1 ruleset has one u64 field. An older kernel will
        // reject unknown rights. The returned descriptor is freshly owned.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &HANDLED,
                size_of::<u64>(),
                0u32,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful landlock_create_ruleset returned a new fd.
        let rules = unsafe { File::from_raw_fd(fd as i32) };
        if let Some(file) = folder {
            let rule = PathBeneath {
                allowed: WRITE | REMOVE | MAKE | TRUNCATE,
                parent: file.as_raw_fd(),
            };
            // SAFETY: packed ABI structure and both descriptors live through this syscall.
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_landlock_add_rule,
                    rules.as_raw_fd(),
                    1u32,
                    &rule,
                    0u32,
                )
            };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(rules)
    }

    impl Job {
        pub(super) fn invoke(&self, query: bool, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
            let rules = ruleset((!query).then_some(&self.handle)).map_err(error)?;
            let work = self.project.path();
            let mut output = tempfile::tempfile_in(work).map_err(error)?;
            let mut cmd = Command::new(&self.exe);
            cmd.env_clear()
                .current_dir(work)
                .env("HOME", work)
                .env("TMPDIR", work)
                .env("XDG_CONFIG_HOME", work)
                .env("PATH", "/usr/bin")
                .env("LANG", "C")
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            if query {
                cmd.stdout(output.try_clone().map_err(error)?);
            } else {
                cmd.stdout(Stdio::null());
            }
            match self.tool {
                Tool::Bun => {
                    cmd.env("BUN_INSTALL_CACHE_DIR", &self.folder)
                        .env("DO_NOT_TRACK", "1")
                        .args(["pm", "cache"]);
                    if !query {
                        cmd.arg("rm");
                    }
                }
                Tool::UvPrune | Tool::UvClean => {
                    let action = if query {
                        "dir"
                    } else if self.tool == Tool::UvPrune {
                        "prune"
                    } else {
                        "clean"
                    };
                    cmd.env("UV_LOCK_TIMEOUT", "5")
                        .args(["--no-config", "--offline", "--cache-dir"])
                        .arg(&self.folder)
                        .args(["cache", action]);
                }
            }
            // SAFETY: after fork call only async-signal-safe, allocation-free
            // system calls. Restrict the child process alone, never the host.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                        || libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0u32)
                            < 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let mut child = cmd.spawn().map_err(error)?;
            let deadline = Instant::now() + Duration::from_secs(if query { 10 } else { 120 });
            loop {
                if let Some(status) = child.try_wait().map_err(error)? {
                    if !status.success() {
                        return Err(format!("Cache command exited with {status}"));
                    }
                    break;
                }
                if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(
                        "Cache command interrupted or timed out. Check partial results.".into(),
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            output.rewind().map_err(error)?;
            let mut bytes = Vec::new();
            output.take(8192).read_to_end(&mut bytes).map_err(error)?;
            Ok(bytes)
        }
    }

    pub(super) mod flatpak {
        use crate::model::{Action, Item, Tier};
        use sha2::{Digest, Sha256};
        use std::fs::{self, File};
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        use std::path::{Component, Path, PathBuf};
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        fn token(s: &str) -> bool {
            !s.is_empty()
                && s.len() <= 64
                && !s.starts_with('.')
                && !s.ends_with('.')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        }
        fn app_id(s: &str) -> bool {
            s.len() <= 255
                && s.split('.').count() >= 3
                && s.split('.').all(|part| {
                    !part.is_empty()
                        && part.as_bytes()[0].is_ascii_alphabetic()
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
        }
        fn commit(s: &str) -> bool {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }

        struct Spec {
            app: String,
            arch: String,
            branch: String,
        }
        impl Spec {
            fn refspec(&self) -> String {
                format!("{}/{}/{}", self.app, self.arch, self.branch)
            }
        }

        fn spec(item: &Item) -> Result<Spec, String> {
            if item.tier != Tier::Regenerable {
                return Err("Flatpak removal requires the Regenerable tier".into());
            }
            let Action::Command { argv, cwd: None } = &item.action else {
                return Err("Unsupported Flatpak action".into());
            };
            let args = argv.iter().map(String::as_str).collect::<Vec<_>>();
            let [
                "flatpak",
                "uninstall",
                "--user",
                "--noninteractive",
                refspec,
            ] = args.as_slice()
            else {
                return Err("This command has no permitted Flatpak removal shape".into());
            };
            let parts = refspec.split('/').collect::<Vec<_>>();
            if parts.len() != 3 || !app_id(parts[0]) || !token(parts[1]) || !token(parts[2]) {
                return Err("Flatpak reference is not an app/arch/branch triple".into());
            }
            let expected = format!("flatpak:uninstall:{}:{}:{}", parts[0], parts[1], parts[2]);
            if item.id != expected {
                return Err("Flatpak item id does not match its command".into());
            }
            Ok(Spec {
                app: parts[0].to_owned(),
                arch: parts[1].to_owned(),
                branch: parts[2].to_owned(),
            })
        }

        struct Target {
            deploy: PathBuf,
            commit_dir: PathBuf,
            base: PathBuf,
            active: PathBuf,
            exe: PathBuf,
        }

        fn trusted_flatpak(root: &Path) -> Result<PathBuf, String> {
            for base in ["/usr/bin", "/usr/local/bin"] {
                let path = Path::new(base).join("flatpak");
                if path.starts_with(root)
                    || !path.ancestors().all(|p| {
                        fs::symlink_metadata(p)
                            .is_ok_and(|m| !m.is_symlink() && m.uid() == 0 && m.mode() & 0o022 == 0)
                    })
                {
                    continue;
                }
                let mut magic = [0u8; 4];
                if path.is_file()
                    && File::open(&path)
                        .and_then(|mut f| f.read_exact(&mut magic))
                        .is_ok()
                    && &magic == b"\x7fELF"
                {
                    return Ok(path);
                }
            }
            Err("No trusted native flatpak executable outside the scan".into())
        }

        fn validate(item: &Item, root: &Path) -> Result<(Spec, Target), String> {
            // SAFETY: geteuid takes no arguments and has no preconditions.
            let uid = unsafe { libc::geteuid() };
            if uid == 0 {
                return Err("Flatpak removal requires an unprivileged user".into());
            }
            let spec = spec(item)?;
            let home = directories::BaseDirs::new()
                .ok_or("No user home")?
                .home_dir()
                .to_path_buf();
            if home != root {
                return Err("Flatpak inventory is only available in a home scan".into());
            }
            let base = home
                .join(".local/share/flatpak/app")
                .join(&spec.app)
                .join(&spec.arch)
                .join(&spec.branch);
            let deploy = PathBuf::from(
                item.path
                    .as_deref()
                    .ok_or("Flatpak deployment path is missing")?,
            );
            let relative = deploy
                .strip_prefix(&base)
                .map_err(|_| "Flatpak target is outside its user deployment directory")?;
            let parts = relative
                .components()
                .map(|c| match c {
                    Component::Normal(s) => s.to_str(),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("Flatpak deployment path is malformed")?;
            if parts.len() != 2 || parts[1] != "deploy" || !commit(parts[0]) {
                return Err("Flatpak target is not a deployment marker".into());
            }
            let expected = serde_json::json!({
                "flatpak": {
                    "ref": spec.refspec(),
                    "deploy": deploy.to_str().ok_or("Flatpak path is not UTF-8")?
                }
            });
            if item.target.as_ref() != Some(&expected) {
                return Err("Flatpak target changed or is unsupported".into());
            }
            let commit_dir = base.join(parts[0]);
            let active = fs::read_link(base.join("active"))
                .map_err(|_| "Flatpak deployment is no longer active")?;
            if active != Path::new(parts[0]) {
                return Err("Flatpak active deployment changed".into());
            }
            let marker = fs::symlink_metadata(&deploy)
                .map_err(|_| "Flatpak deployment marker is unavailable")?;
            if !marker.file_type().is_file() || marker.uid() != uid || marker.mode() & 0o022 != 0 {
                return Err("Flatpak deployment marker has unverified ownership or type".into());
            }
            for dir in [&base, &commit_dir] {
                let meta = fs::symlink_metadata(dir)
                    .map_err(|_| "Flatpak deployment directory is unavailable")?;
                if !meta.is_dir() || meta.file_type().is_symlink() || meta.uid() != uid {
                    return Err("Flatpak deployment directory ownership changed".into());
                }
            }
            let exe = trusted_flatpak(root)?;
            Ok((
                spec,
                Target {
                    deploy,
                    commit_dir,
                    base,
                    active,
                    exe,
                },
            ))
        }

        pub(crate) fn available(item: &Item, root: &Path) -> bool {
            validate(item, root).is_ok()
        }

        pub(crate) struct Job {
            pub(crate) digest: String,
            exe: PathBuf,
            home: PathBuf,
            refspec: String,
            deploy: PathBuf,
        }

        pub(crate) fn prepare(
            item: &Item,
            root: &Path,
            cancel: &AtomicBool,
        ) -> Result<Job, String> {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let (spec, target) = validate(item, root)?;
            let exe_identity = smd_platform::fingerprint(&target.exe).map_err(|e| e.to_string())?;
            let marker = fs::symlink_metadata(&target.deploy).map_err(|e| e.to_string())?;
            let mut hash = Sha256::new();
            hash.update(
                serde_json::to_vec(&(
                    item,
                    &target.deploy,
                    &target.commit_dir,
                    &target.base,
                    &target.active,
                    &target.exe,
                    &exe_identity,
                    marker.len(),
                    marker.mtime(),
                    marker.mtime_nsec(),
                    marker.uid(),
                    marker.mode(),
                ))
                .map_err(|e| e.to_string())?,
            );
            use std::fmt::Write as _;
            let mut digest = String::new();
            for byte in hash.finalize() {
                write!(digest, "{byte:02x}").expect("write digest");
            }
            Ok(Job {
                digest,
                exe: target.exe,
                home: root.to_path_buf(),
                refspec: spec.refspec(),
                deploy: target.deploy,
            })
        }

        impl Job {
            pub(crate) fn invoke(&self, cancel: &AtomicBool) -> Result<(), String> {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let mut cmd = Command::new(&self.exe);
                cmd.env_clear()
                    .current_dir(&self.home)
                    .env("HOME", &self.home)
                    .env("XDG_DATA_HOME", self.home.join(".local/share"))
                    .env("XDG_CONFIG_HOME", self.home.join(".config"))
                    .env("XDG_CACHE_HOME", self.home.join(".cache"))
                    .env("PATH", "/usr/bin:/usr/local/bin:/bin")
                    .env("LANG", "C")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .args(["uninstall", "--user", "--noninteractive", &self.refspec]);
                let mut child = cmd.spawn().map_err(|e| e.to_string())?;
                let deadline = Instant::now() + Duration::from_secs(120);
                loop {
                    if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                        if !status.success() {
                            return Err(format!("Flatpak uninstall exited with {status}"));
                        }
                        break;
                    }
                    if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(
                        "Flatpak uninstall interrupted or timed out. Check the installed app list."
                            .into(),
                    );
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                for _ in 0..20 {
                    match fs::symlink_metadata(&self.deploy) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                        _ => std::thread::sleep(Duration::from_millis(100)),
                    }
                }
                Err("Flatpak exited successfully but the selected deployment still exists".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Tier};

    fn bun(folder: &Path) -> Item {
        Item {
            id: "cache:bun".into(),
            path: folder.to_str().map(str::to_owned),
            tier: Tier::Regenerable,
            action: Action::Command {
                argv: ["bun", "pm", "cache", "rm"].map(str::to_owned).to_vec(),
                cwd: None,
            },
            target: Some(
                serde_json::json!({"bunCache":{"path":folder.to_str(),"real":folder.to_str(),"folder":{"volume":"mock:volume","id":format!("{:032x}",91)}}}),
            ),
            ..Item::default()
        }
    }

    #[test]
    fn stale_targets_and_moved_parents_require_a_fresh_preview() {
        let f = tempfile::tempdir().unwrap();
        let root = f.path();
        let cache = root.join(".bun/install/cache");
        let mut row = bun(&cache);
        let tool = Tool::from_item(&row).unwrap();
        assert!(
            tool.verify_target(&row, root, &cache, "mock:volume", 91)
                .is_ok()
        );
        assert!(
            tool.verify_target(&row, root, &cache, "mock:replacement", 91)
                .is_err()
        );
        assert!(
            tool.verify_target(&row, root, &cache, "mock:volume", 92)
                .is_err()
        );
        assert!(
            tool.verify_target(&row, &root.join("other"), &cache, "mock:volume", 91)
                .is_err()
        );
        assert!(
            tool.verify_target(&row, &cache, &cache, "mock:volume", 91)
                .is_err()
        );
        row.target.as_mut().unwrap()["bunCache"]["real"] = serde_json::json!("moved");
        assert!(
            tool.verify_target(&row, root, &cache, "mock:volume", 91)
                .is_err()
        );
        row.target = None;
        assert!(
            tool.verify_target(&row, root, &cache, "mock:volume", 91)
                .is_err()
        );
    }

    #[test]
    fn legacy_bun_plan_with_no_directory_identity_cannot_run() {
        let f = tempfile::tempdir().unwrap();
        let folder = f.path().join(".bun/install/cache");
        let mut row = bun(&folder);
        let tool = Tool::from_item(&row).unwrap();
        row.target.as_mut().unwrap()["bunCache"]
            .as_object_mut()
            .unwrap()
            .remove("folder");
        let saved = serde_json::to_vec(&row).unwrap();
        let decoded = serde_json::from_slice::<Item>(&saved).unwrap();
        assert!(
            tool.verify_target(&decoded, f.path(), &folder, "mock:volume", 91)
                .is_err()
        );
        let old = Item {
            target: None,
            action: Action::Delete {
                path: folder.to_string_lossy().into_owned(),
            },
            ..decoded
        };
        assert!(Tool::from_item(&old).is_err());
    }

    #[test]
    fn unexpected_argv_cwd_and_item_ids_cannot_choose_a_program() {
        let mut row = bun(Path::new("unused"));
        assert_eq!(Tool::from_item(&row), Ok(Tool::Bun));
        let Action::Command { ref mut argv, .. } = row.action else {
            panic!()
        };
        argv.push("extra".into());
        assert!(Tool::from_item(&row).is_err());
        row.action = Action::Command {
            argv: ["uv", "cache", "prune"].map(str::to_owned).to_vec(),
            cwd: None,
        };
        assert!(Tool::from_item(&row).is_err());
        row.id = "uv:prune".into();
        assert_eq!(Tool::from_item(&row), Ok(Tool::UvPrune));
        if let Action::Command { ref mut cwd, .. } = row.action {
            *cwd = Some("project".into());
        }
        assert!(Tool::from_item(&row).is_err());
    }

    #[test]
    fn cache_dir_probe_must_confirm_one_identical_path() {
        let folder = Path::new("test/缓存 with spaces");
        assert!(
            Tool::Bun
                .validate_answer("test/缓存 with spaces\n".as_bytes(), folder)
                .is_ok()
        );
        for bytes in [
            &b""[..],
            b"different\n",
            b"first\nsecond\n",
            b"foo\0bar",
            b"\xff",
        ] {
            assert!(Tool::Bun.validate_answer(bytes, folder).is_err());
        }
    }

    #[test]
    fn cancelled_or_changed_command_never_reaches_the_mock_runner() {
        let mut called = 0;
        let mut mock = || {
            called += 1;
            Ok(())
        };
        assert!(dispatch("actual", "stale", &AtomicBool::new(false), &mut mock).is_err());
        assert!(dispatch("actual", "actual", &AtomicBool::new(true), &mut mock).is_err());
        assert!(dispatch("", "", &AtomicBool::new(false), &mut mock).is_err());
        assert!(dispatch("actual", "actual", &AtomicBool::new(false), &mut mock).is_ok());
        assert_eq!(called, 1);
    }
}
