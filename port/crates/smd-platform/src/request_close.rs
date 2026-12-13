//! Ask one verified process to exit, without accepting a PID, a program
//! path or a signal from the frontend. Success means a request was sent.
//! Cleanup still requires another scan, preview and explicit confirmation.
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "No single eligible local process / 没有唯一可请求退出的本机程序",
    )
}

#[derive(Debug, PartialEq, Eq)]
struct Candidate {
    pid: u32,
    image: PathBuf,
}

fn product_directory(dir: &Path) -> bool {
    dir.is_absolute()
        && dir.parent().and_then(Path::parent).is_some()
        && dir
            .components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir))
        && dir
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
        && matches!(
            dir.file_name().and_then(|s| s.to_str()),
            Some(".venv" | "venv" | "target" | "node_modules" | ".build")
        )
}

fn eligible(candidate: &Candidate, dir: &Path, caller: u32, parents: &HashMap<u32, u32>) -> bool {
    if candidate.pid <= 1
        || candidate.image == dir
        || !candidate.image.starts_with(dir)
        || candidate
            .image
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
        || candidate
            .image
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || candidate
            .image
            .file_stem()
            .and_then(|s| s.to_str())
            .is_none_or(|s| s.eq_ignore_ascii_case("smd") || s.eq_ignore_ascii_case("smd-gui"))
        || parents.get(&candidate.pid).is_none_or(|p| *p <= 1)
    {
        return false;
    }
    // A missing ancestor may have exited. Refuse uncertain chains rather
    // than risk closing the caller or an application hosting the caller.
    let mut current = caller;
    let mut seen = HashSet::new();
    while current > 1 {
        if !seen.insert(current) || current == candidate.pid {
            return false;
        }
        let Some(&p) = parents.get(&current) else {
            return false;
        };
        current = p;
    }
    true
}

fn locate(dir: &Path) -> io::Result<Candidate> {
    let (parents, candidates) = platform::enumerate(dir)?;
    let mut iter = candidates.into_iter();
    let item = iter.next().ok_or_else(refused)?;
    if iter.next().is_some() || !eligible(&item, dir, std::process::id(), &parents) {
        return Err(refused());
    }
    Ok(item)
}

type Seen = (HashMap<u32, u32>, Vec<Candidate>);

/// The engine verifies project ownership and permissions before reaching here.
/// The supplied callback must be a local user confirmation for this exact
/// executable and PID. No confirmation is cached or carried over to a retry.
pub fn request(
    target: &Path,
    cancel: &AtomicBool,
    confirm: impl FnOnce(&Path, u32) -> bool,
) -> io::Result<bool> {
    if cancel.load(Ordering::Acquire) {
        return Ok(false);
    }
    if !product_directory(target) {
        return Err(refused());
    }
    let root = crate::fingerprint(target)?;
    let candidate = locate(target)?;
    let image = crate::fingerprint(&candidate.image)?;
    if root.0 != image.0 || std::env::current_exe()? == candidate.image {
        return Err(refused());
    }
    let pinned = platform::Pinned::open(target, &candidate)?;
    let recheck = || {
        if crate::fingerprint(target)? != root
            || crate::fingerprint(&candidate.image)? != image
            || locate(target)? != candidate
        {
            return Err(refused());
        }
        pinned.validate(&candidate)
    };
    if cancel.load(Ordering::Acquire) || !confirm(&candidate.image, candidate.pid) {
        return Ok(false);
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(false);
    }
    recheck()?;
    if cancel.load(Ordering::Acquire) {
        return Ok(false);
    }
    pinned.send(&candidate, cancel)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::fs::{self, File};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;

    fn stat(pid: u32) -> io::Result<(u32, u64)> {
        let raw = fs::read(format!("/proc/{pid}/stat"))?;
        let end = raw.iter().rposition(|&b| b == b')').ok_or_else(refused)?;
        let fields = std::str::from_utf8(&raw[end + 1..]).map_err(|_| refused())?;
        let mut rest = fields.split_ascii_whitespace();
        let parent = rest
            .nth(1)
            .and_then(|n| n.parse().ok())
            .ok_or_else(refused)?;
        // Fields 4 -> 22 (parent pid -> start time).
        let started = rest
            .nth(17)
            .and_then(|n| n.parse().ok())
            .ok_or_else(refused)?;
        Ok((parent, started))
    }

    pub(super) fn enumerate(dir: &Path) -> io::Result<Seen> {
        let mut parents = HashMap::new();
        let mut candidates = vec![];
        for entry in fs::read_dir("/proc")? {
            let entry = entry?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if let Ok((parent, _)) = stat(pid) {
                parents.insert(pid, parent);
            }
            if let Ok(image) = fs::read_link(entry.path().join("exe"))
                && image.starts_with(dir)
            {
                candidates.push(Candidate { pid, image });
            }
        }
        Ok((parents, candidates))
    }

    fn owner(pid: u32) -> io::Result<u32> {
        // SAFETY: These functions take no pointers or borrowed resources.
        let (uid, euid, gid, egid, session, other) = unsafe {
            (
                libc::getuid(),
                libc::geteuid(),
                libc::getgid(),
                libc::getegid(),
                libc::getsid(0),
                libc::getsid(pid as i32),
            )
        };
        if uid == 0
            || uid != euid
            || gid != egid
            || session <= 0
            || session != other
            || pid == other as u32
        {
            return Err(refused());
        }
        let status = fs::read(format!("/proc/{pid}/status"))?;
        let status = String::from_utf8_lossy(&status);
        let field = |key: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .map(str::trim)
        };
        let uids = field("Uid:").ok_or_else(refused)?;
        let ids = uids
            .split_ascii_whitespace()
            .filter_map(|s| s.parse::<u32>().ok())
            .collect::<Vec<_>>();
        if ids != [uid; 4]
            || field("CapEff:").and_then(|s| u64::from_str_radix(s, 16).ok()) != Some(0)
        {
            return Err(refused());
        }
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup"))?;
        if cgroup.lines().any(|line| {
            line.split('/')
                .any(|s| s.ends_with(".service") || s == "system.slice")
        }) {
            return Err(refused());
        }
        Ok(uid)
    }

    pub(super) struct Pinned {
        descriptor: File,
        started: u64,
        dir: PathBuf,
    }
    impl Pinned {
        pub(super) fn open(dir: &Path, candidate: &Candidate) -> io::Result<Self> {
            // SAFETY: pidfd_open with flags 0 takes only scalar arguments.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, candidate.pid, 0) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: on success the kernel transfers ownership of a new fd.
            let descriptor = unsafe { File::from_raw_fd(fd as i32) };
            let reserved = Self {
                descriptor,
                started: stat(candidate.pid)?.1,
                dir: dir.into(),
            };
            reserved.validate(candidate)?;
            Ok(reserved)
        }
        pub(super) fn validate(&self, candidate: &Candidate) -> io::Result<()> {
            let pid = candidate.pid;
            let uid = owner(pid)?;
            let link = format!("/proc/{pid}/exe");
            let image = fs::metadata(&link)?;
            let disk = fs::symlink_metadata(&candidate.image)?;
            let root = fs::symlink_metadata(&self.dir)?;
            if fs::read_link(&link)? != candidate.image
                || !disk.is_file()
                || image.dev() != disk.dev()
                || image.ino() != disk.ino()
                || disk.nlink() != 1
                || disk.uid() != uid
                || root.uid() != uid
                || !root.is_dir()
                || root.mode() & 0o022 != 0
                || disk.mode() & 0o6022 != 0
                || stat(pid)?.1 != self.started
            {
                return Err(refused());
            }
            let mut readiness = libc::pollfd {
                fd: self.descriptor.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: a single initialized pollfd remains valid for the call.
            if unsafe { libc::poll(&mut readiness, 1, 0) } != 0 {
                return Err(refused());
            }
            Ok(())
        }
        pub(super) fn send(&self, candidate: &Candidate, cancel: &AtomicBool) -> io::Result<bool> {
            self.validate(candidate)?;
            if cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            // SAFETY: the signal is fixed and the descriptor identifies the
            // same live process the user confirmed. No raw-PID fallback.
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.descriptor.as_raw_fd(),
                    libc::SIGTERM,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(true)
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{
            ERROR_NO_MORE_FILES, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
        },
        Security::{
            EqualSid, GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_STATISTICS,
            TOKEN_USER, TokenElevation, TokenSessionId, TokenStatistics, TokenUser,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, GetFileInformationByHandle,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                GetCurrentProcess, IsProcessCritical, OpenProcess, OpenProcessToken,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
                WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
            PostMessageW, WM_CLOSE,
        },
    };

    /// Only called with handles freshly returned by Win32 for this module.
    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: callers transfer a newly acquired, closable handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn process(pid: u32) -> io::Result<OwnedHandle> {
        // SAFETY: query + wait only. No termination or VM access rights.
        owned(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        })
    }

    fn image(process: &OwnedHandle) -> io::Result<PathBuf> {
        let mut data = vec![0u16; 32768];
        let mut len = data.len() as u32;
        // SAFETY: process lives through the query, len is measured in WCHARs.
        if unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, data.as_mut_ptr(), &mut len)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(OsString::from_wide(&data[..len as usize]).into())
    }

    pub(super) fn enumerate(dir: &Path) -> io::Result<Seen> {
        // SAFETY: a newly acquired process snapshot, no thread/module access.
        let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
        let mut row = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut parents = HashMap::new();
        let mut candidates = vec![];
        // SAFETY: the PROCESSENTRY32W has its required size and stays alive.
        let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut row) };
        while more != 0 {
            let pid = row.th32ProcessID;
            parents.insert(pid, row.th32ParentProcessID);
            if let Ok(handle) = process(pid)
                && let Ok(exe) = image(&handle)
                && exe.starts_with(dir)
            {
                candidates.push(Candidate { pid, image: exe });
            }
            // SAFETY: snapshot and row remain valid until enumeration finishes.
            more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut row) };
        }
        // SAFETY: inspected immediately after the last Process32NextW.
        if unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
            return Err(refused());
        }
        Ok((parents, candidates))
    }

    struct Owner {
        user: Box<[usize; 64]>,
        session: u32,
        auth: (u32, i32),
    }

    impl Owner {
        fn read(process: HANDLE) -> io::Result<Self> {
            let mut raw = null_mut();
            // SAFETY: the caller keeps the process handle valid and raw writable.
            if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
                return Err(refused());
            }
            let token = owned(raw)?;
            // Allocate the buffer on the heap so TOKEN_USER's SID pointer
            // cannot become stale when this structure moves.
            let mut user = Box::new([0usize; 64]);
            let mut len = 0;
            let mut stats = TOKEN_STATISTICS::default();
            let mut elevated = TOKEN_ELEVATION::default();
            let mut session = 0u32;
            // SAFETY: all target buffers have correct alignment and capacity.
            unsafe {
                if GetTokenInformation(
                    token.as_raw_handle(),
                    TokenElevation,
                    (&raw mut elevated).cast(),
                    size_of_val(&elevated) as u32,
                    &mut len,
                ) == 0
                    || elevated.TokenIsElevated != 0
                    || GetTokenInformation(
                        token.as_raw_handle(),
                        TokenSessionId,
                        (&raw mut session).cast(),
                        size_of_val(&session) as u32,
                        &mut len,
                    ) == 0
                    || session == 0
                    || GetTokenInformation(
                        token.as_raw_handle(),
                        TokenStatistics,
                        (&raw mut stats).cast(),
                        size_of_val(&stats) as u32,
                        &mut len,
                    ) == 0
                    || GetTokenInformation(
                        token.as_raw_handle(),
                        TokenUser,
                        user.as_mut_ptr().cast(),
                        size_of_val(&*user) as u32,
                        &mut len,
                    ) == 0
                {
                    return Err(refused());
                }
            }
            let auth = (
                stats.AuthenticationId.LowPart,
                stats.AuthenticationId.HighPart,
            );
            Ok(Self {
                user,
                session,
                auth,
            })
        }

        fn same(&self, other: &Self) -> bool {
            // SAFETY: TokenUser succeeded for both buffers; their allocations
            // and SIDs remain pinned and alive for this comparison.
            self.session == other.session
                && self.auth == other.auth
                && unsafe {
                    let left = (*self.user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                    let right = (*other.user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                    EqualSid(left, right) != 0
                }
        }
    }

    struct WindowSearch {
        pid: u32,
        found: Option<usize>,
        ambiguous: bool,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: isize) -> i32 {
        // SAFETY: EnumWindows passes back our live WindowSearch by pointer.
        let state = unsafe { &mut *(data as *mut WindowSearch) };
        let mut pid = 0;
        // SAFETY: all windows come from EnumWindows. Reject invisible and owned windows.
        if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0
            && pid == state.pid
            && unsafe { IsWindowVisible(hwnd) } != 0
            && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
            && state.found.replace(hwnd as usize).is_some()
        {
            state.ambiguous = true;
        }
        1
    }

    fn main_window(pid: u32) -> io::Result<usize> {
        let mut search = WindowSearch {
            pid,
            found: None,
            ambiguous: false,
        };
        // SAFETY: the synchronous enumeration cannot outlive the stack value.
        if unsafe { EnumWindows(Some(visit), (&raw mut search) as isize) } == 0 || search.ambiguous
        {
            return Err(refused());
        }
        search.found.ok_or_else(refused)
    }

    pub(super) struct Pinned {
        process: OwnedHandle,
        _file: File,
        window: usize,
    }

    impl Pinned {
        pub(super) fn open(_dir: &Path, c: &Candidate) -> io::Result<Self> {
            let process = process(c.pid)?;
            let file = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&c.image)?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: file and its output record remain valid.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
                || info.nNumberOfLinks != 1
            {
                return Err(refused());
            }
            let reserved = Self {
                process,
                _file: file,
                window: main_window(c.pid)?,
            };
            reserved.validate(c)?;
            Ok(reserved)
        }
        pub(super) fn validate(&self, c: &Candidate) -> io::Result<()> {
            let handle = self.process.as_raw_handle();
            let mut critical = 1;
            // SAFETY: query-only process handle, valid output, zero timeout.
            if unsafe { WaitForSingleObject(handle, 0) } != WAIT_TIMEOUT
                || unsafe { IsProcessCritical(handle, &mut critical) } == 0
                || critical != 0
                || image(&self.process)? != c.image
                || main_window(c.pid)? != self.window
            {
                return Err(refused());
            }
            // SAFETY: GetCurrentProcess returns a borrowed pseudo-handle.
            let caller = Owner::read(unsafe { GetCurrentProcess() })?;
            if !caller.same(&Owner::read(handle)?) {
                return Err(refused());
            }
            Ok(())
        }
        pub(super) fn send(&self, c: &Candidate, cancel: &AtomicBool) -> io::Result<bool> {
            self.validate(c)?;
            let mut pid = 0;
            let hwnd = self.window as HWND;
            // SAFETY: re-check ownership immediately before posting. No pointer
            // or user-controlled content is sent to the application's window.
            if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0
                || pid != c.pid
                || unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } != WAIT_TIMEOUT
            {
                return Err(refused());
            }
            if cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            // SAFETY: WM_CLOSE is advisory. The receiving app can refuse it.
            if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unrelated_directories_before_lookup_or_prompt() {
        let temp = std::env::temp_dir();
        for path in [
            temp.join("source"),
            temp.join("build"),
            temp.join("target/sub"),
            temp.join("foo/../target"),
            PathBuf::from("target"),
        ] {
            assert!(
                request(&path, &AtomicBool::new(false), |_, _| panic!(
                    "unexpected prompt"
                ))
                .is_err()
            );
        }
        assert!(
            !request(
                &temp.join("project/target"),
                &AtomicBool::new(true),
                |_, _| panic!("already cancelled")
            )
            .unwrap()
        );
    }

    #[test]
    fn a_pid_or_similar_prefix_never_authorizes_anything() {
        let dir = Path::new("project/target");
        let proc = |pid, file: &str| Candidate {
            pid,
            image: PathBuf::from(file),
        };
        let parents = HashMap::from([(34, 33), (33, 32), (32, 1), (48, 32), (51, 1), (52, 0)]);
        for pid in [0, 1, 34, 33, 32, 51, 52] {
            assert!(!eligible(
                &proc(pid, "project/target/app"),
                dir,
                34,
                &parents
            ));
        }
        for path in [
            "project/target-extra/app",
            "project/target",
            "project/target/smd-gui.exe",
            "project/target/../outside",
        ] {
            assert!(!eligible(&proc(48, path), dir, 34, &parents));
        }
        assert!(eligible(
            &proc(48, "project/target/debug/viewer"),
            dir,
            34,
            &parents
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a non-root isolated Linux session with procfs and pidfd"]
    fn confirmed_child_only_and_cancellation_keeps_it_alive() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;
        let fixture = crate::tests::Fixture::new();
        let target = fixture.0.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = target.join("fixture-sleep");
        std::fs::copy("/usr/bin/sleep", &file).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        let run = || Command::new(&file).arg("6").spawn().unwrap();
        let mut child = run();
        let cancel = AtomicBool::new(false);
        let verify = |exe: &Path, pid: u32| {
            assert_eq!(exe, file);
            assert_eq!(pid, child.id());
        };
        assert!(
            !request(&target, &cancel, |exe, pid| {
                verify(exe, pid);
                false
            })
            .unwrap()
        );
        assert!(
            !request(&target, &cancel, |exe, pid| {
                verify(exe, pid);
                cancel.store(true, Ordering::Release);
                true
            })
            .unwrap()
        );
        assert!(child.try_wait().unwrap().is_none());
        cancel.store(false, Ordering::Release);
        let mut extra = None;
        let result = request(&target, &cancel, |exe, pid| {
            assert_eq!(exe, file);
            assert_eq!(pid, child.id());
            extra = Some(run());
            true
        });
        assert!(result.is_err());
        assert!(child.try_wait().unwrap().is_none());
        let mut other = extra.unwrap();
        assert!(other.try_wait().unwrap().is_none());
        std::fs::rename(&file, fixture.0.join("moved")).unwrap();
        std::fs::copy("/usr/bin/sleep", &file).unwrap();
        // With the original children still pinned to the old image, a fresh
        // request must never affect either child at its new location.
        assert!(request(&target, &cancel, |_, _| panic!("unexpected prompt")).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut approved = run();
        assert!(
            request(&target, &cancel, |exe, pid| {
                assert_eq!(exe, file);
                assert_eq!(pid, approved.id());
                true
            })
            .unwrap()
        );
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(approved.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(child.wait().unwrap().success());
        assert!(other.wait().unwrap().success());
    }
}
