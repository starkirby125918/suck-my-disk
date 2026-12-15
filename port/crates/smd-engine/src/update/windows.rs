//! Per-user NSIS handoff. Never spawn setup as a child of the administrator
//! WebView. Only signed, in-memory installers may enter this private module.
use super::{MAX_METADATA, MAX_PACKAGE, read, sha256, stage::Parent};
use crate::store::msg as io_error;
use semver::Version;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Path, PathBuf};
use windows::Win32::{
    Foundation::{HANDLE, HWND},
    Security::{
        GetLengthSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
        TOKEN_ELEVATION, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenElevation,
        TokenIntegrityLevel, TokenSessionId, TokenUser,
    },
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
            CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider,
        },
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
        Variant::VARIANT,
    },
    UI::{
        Shell::{
            AttachmentServices, CSIDL_DESKTOP, IAttachmentExecute, IShellBrowser, IShellDispatch2,
            IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND,
            SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        },
        WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL},
    },
};
use windows::core::{BSTR, HSTRING, Interface};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ,
    },
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW},
};

const INVALID: &str = "Cannot verify the existing installation / 无法核实现有安装";
const DESKTOP: &str =
    "A matching standard-user Windows desktop is required / 需要同一用户的普通权限 Windows 桌面";
const MEDIUM: u32 = 0x2000; // SECURITY_MANDATORY_MEDIUM_RID

#[derive(Debug, PartialEq)]
struct Installation {
    kind: &'static str,
    location: PathBuf,
    version: Version,
    marker: String,
}

fn registration(kind: &str, field: &str) -> Result<Option<String>, String> {
    let key = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\io.github.starkirby125918.smd.{}",
        kind.to_ascii_uppercase()
    );
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut data = [0u16; 1024];
    let mut bytes = size_of_val(&data) as u32;
    // SAFETY: both strings are terminated and bytes is the exact buffer size.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(&key).as_ptr(),
            wide(field).as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result == 2 {
        return Ok(None);
    } // ERROR_FILE_NOT_FOUND
    if result != 0 || bytes < 4 || !bytes.is_multiple_of(2) {
        return Err(INVALID.into());
    }
    let data = &data[..bytes as usize / 2 - 1];
    if data.contains(&0) {
        return Err(INVALID.into());
    }
    Ok(Some(String::from_utf16(data).map_err(io_error)?))
}

fn inventory(data: &[u8], kind: &str, version: &str, image: &str, digest: &str) -> bool {
    // NSIS writes the marker as ASCII (all values are package constants or hashes).
    let Ok(text) = std::str::from_utf8(data) else {
        return false;
    };
    let mut section = "";
    let mut entries = BTreeMap::new();
    for line in text.lines().filter(|s| !s.is_empty()) {
        if matches!(line, "[Package]" | "[SHA256]") {
            section = line;
        } else if let Some((key, value)) = line.split_once('=') {
            if section.is_empty() || entries.insert((section, key), value).is_some() {
                return false;
            }
        } else {
            return false;
        }
    }
    let owner = format!(
        "io.github.starkirby125918.smd.{}",
        kind.to_ascii_uppercase()
    );
    entries.get(&("[Package]", "Owner")) == Some(&owner.as_str())
        && entries.get(&("[Package]", "Version")) == Some(&version)
        && entries
            .get(&("[SHA256]", image))
            .is_some_and(|s| s.eq_ignore_ascii_case(digest))
}

fn valid_folder(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && parts.next() == Some(Component::RootDir)
        && path.file_name().is_some()
        && parts.all(|part| {
            matches!(part, Component::Normal(name) if name.to_str().is_some_and(|s|
            !s.contains(':') && !s.ends_with(['.',' ']) && !s.chars().any(char::is_control)))
        })
}

fn matches_image(kind: &str, name: &str) -> bool {
    match kind {
        "cli" => {
            name.eq_ignore_ascii_case("smd.exe") || name.eq_ignore_ascii_case("suck-my-disk.exe")
        }
        "gui" => name.eq_ignore_ascii_case("smd-gui.exe"),
        _ => false,
    }
}

fn installed(kind: &'static str, running: Option<&Path>) -> Result<Option<Installation>, String> {
    let Some(folder) = registration(kind, "InstallLocation")? else {
        return Ok(None);
    };
    let location = PathBuf::from(folder);
    if !valid_folder(&location) {
        return Err(INVALID.into());
    }
    let image = if kind == "gui" {
        "smd-gui.exe"
    } else {
        "smd.exe"
    };
    if let Some(exe) = running {
        let expected = exe.file_name().and_then(|s| s.to_str()).ok_or(INVALID)?;
        if !matches_image(kind, expected) {
            return Ok(None);
        }
        // A portable binary must not adopt a different installation.
        if smd_platform::fingerprint(exe.parent().ok_or(INVALID)?).map_err(io_error)?
            != smd_platform::fingerprint(&location).map_err(io_error)?
        {
            return Ok(None);
        }
    }
    let _pin = Parent::open(&location)?;
    let marker = read(&location.join(".smd-owner.ini"), MAX_METADATA)?;
    let hash = sha256(&marker);
    let value = |field| registration(kind, field)?.ok_or_else(|| INVALID.to_string());
    let text = value("DisplayVersion")?;
    let version = Version::parse(&text).map_err(io_error)?;
    if !value("ManifestSHA256")?.eq_ignore_ascii_case(&hash)
        || running.is_some() && text != env!("CARGO_PKG_VERSION")
        || !inventory(
            &marker,
            kind,
            &text,
            image,
            &sha256(&read(&location.join(image), MAX_PACKAGE)?),
        )
    {
        return Err(INVALID.into());
    }
    if kind == "cli"
        && !inventory(
            &marker,
            kind,
            &text,
            "suck-my-disk.exe",
            &sha256(&read(&location.join("suck-my-disk.exe"), MAX_PACKAGE)?),
        )
    {
        return Err(INVALID.into());
    }
    Ok(Some(Installation {
        kind,
        location,
        version,
        marker: hash,
    }))
}

fn targets(gui: bool, sync_cli: bool) -> Result<Vec<Installation>, String> {
    let exe = std::env::current_exe().map_err(io_error)?;
    let Some(primary) = installed(if gui { "gui" } else { "cli" }, Some(&exe))? else {
        // A missing or stale registry entry doesn't turn an installed copy
        // into a portable one. Leave damaged installations for interactive repair.
        match fs::symlink_metadata(exe.with_file_name(".smd-owner.ini")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(INVALID.into()),
        }
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    if gui
        && sync_cli
        && let Some(cli) = installed("cli", None)?
    {
        out.push(cli);
    }
    out.push(primary);
    Ok(out)
}

pub(super) fn components(gui: bool, sync_cli: bool) -> Result<Option<Vec<String>>, String> {
    let items = targets(gui, sync_cli)?;
    Ok((!items.is_empty()).then(|| items.into_iter().map(|i| i.kind.to_owned()).collect()))
}

struct Identity {
    sid: Vec<u8>,
    session: u32,
    elevated: bool,
    integrity: u32,
}

fn identity(process: HANDLE) -> Result<Identity, String> {
    let mut raw = HANDLE::default();
    // SAFETY: process is a live borrowed handle, and a successful call
    // transfers a fresh token handle. No token is duplicated or modified.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) }.map_err(io_error)?;
    // SAFETY: the token now has exactly one owner.
    let token = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let mut data = [0usize; 32];
    let mut len = 0;
    let mut info = |class| {
        // Fixed-size token classes require their exact length. The two SID
        // classes also include variable-length data after the header.
        let bytes = if class == TokenSessionId {
            size_of::<u32>()
        } else if class == TokenElevation {
            size_of::<TOKEN_ELEVATION>()
        } else {
            size_of_val(&data)
        };
        // SAFETY: output is pointer-aligned, its available byte size is provided,
        // and token stays alive throughout. Pointers into data are used only
        // until the next query.
        unsafe {
            GetTokenInformation(
                HANDLE(token.as_raw_handle()),
                class,
                Some(data.as_mut_ptr().cast()),
                bytes as u32,
                &mut len,
            )
            .map_err(io_error)?;
        }
        Ok::<_, String>(data.as_ptr())
    };
    // SAFETY: each successful query returns exactly the requested OS structure.
    // Copy SID bytes before reusing the buffer for the next class.
    unsafe {
        let user = (*info(TokenUser)?.cast::<TOKEN_USER>()).User.Sid;
        if user.is_invalid() || !IsValidSid(user).as_bool() {
            return Err(DESKTOP.into());
        }
        let sid =
            std::slice::from_raw_parts(user.0.cast::<u8>(), GetLengthSid(user) as usize).to_vec();
        let session = *info(TokenSessionId)?.cast::<u32>();
        let elevated = (*info(TokenElevation)?.cast::<TOKEN_ELEVATION>()).TokenIsElevated != 0;
        let level = (*info(TokenIntegrityLevel)?.cast::<TOKEN_MANDATORY_LABEL>())
            .Label
            .Sid;
        if level.is_invalid() || !IsValidSid(level).as_bool() {
            return Err(DESKTOP.into());
        }
        let last = (*GetSidSubAuthorityCount(level))
            .checked_sub(1)
            .ok_or(DESKTOP)?;
        let integrity = *GetSidSubAuthority(level, u32::from(last));
        Ok(Identity {
            sid,
            session,
            elevated,
            integrity,
        })
    }
}

fn matches_desktop(caller: &Identity, shell: &Identity) -> bool {
    caller.session != 0
        && caller.session == shell.session
        && caller.sid == shell.sid
        && !shell.elevated
        && shell.integrity == MEDIUM
        && caller.integrity >= MEDIUM
}

fn pid(window: HWND) -> Result<u32, String> {
    let mut id = 0;
    // SAFETY: borrowed window and a writable process ID.
    if window.0.is_null()
        || unsafe { GetWindowThreadProcessId(window, Some(&mut id)) } == 0
        || id == 0
    {
        return Err(DESKTOP.into());
    }
    Ok(id)
}

struct Desktop {
    process: OwnedHandle,
    id: u32,
}

impl Desktop {
    fn open() -> Result<Self, String> {
        // SAFETY: the returned window is borrowed; OpenProcess returns a new
        // query-only handle, retained until the last dispatch has returned.
        unsafe {
            let id = pid(GetShellWindow())?;
            let handle =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).map_err(io_error)?;
            let process = OwnedHandle::from_raw_handle(handle.0);
            let desktop = Self { process, id };
            desktop.verify()?;
            Ok(desktop)
        }
    }

    fn verify(&self) -> Result<(), String> {
        // SAFETY: borrowed pseudo-handle, owned process handle and live window.
        unsafe {
            if pid(GetShellWindow())? != self.id
                || !matches_desktop(
                    &identity(GetCurrentProcess())?,
                    &identity(HANDLE(self.process.as_raw_handle()))?,
                )
            {
                return Err(DESKTOP.into());
            }
        }
        Ok(())
    }

    fn automation(&self) -> Result<IShellDispatch2, String> {
        // Ask the desktop's own automation object (not Shell.Application in
        // this process) to invoke setup under the original user token.
        // SAFETY: this thread owns an initialized STA. COM objects and out
        // parameters remain live and all references are released before exit.
        unsafe {
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).map_err(io_error)?;
            let mut hwnd = 0;
            let desktop = windows
                .FindWindowSW(
                    &VARIANT::from(CSIDL_DESKTOP as i32),
                    &VARIANT::default(),
                    SWC_DESKTOP,
                    &mut hwnd,
                    SWFO_NEEDDISPATCH,
                )
                .map_err(io_error)?;
            if pid(HWND(hwnd as isize as *mut _))? != self.id {
                return Err(DESKTOP.into());
            }
            let services: IServiceProvider = desktop.cast().map_err(io_error)?;
            let browser: IShellBrowser = services
                .QueryService(&SID_STopLevelBrowser)
                .map_err(io_error)?;
            let view = browser.QueryActiveShellView().map_err(io_error)?;
            let object: IDispatch = view.GetItemObject(SVGIO_BACKGROUND).map_err(io_error)?;
            let folder: IShellFolderViewDual = object.cast().map_err(io_error)?;
            folder
                .Application()
                .map_err(io_error)?
                .cast()
                .map_err(io_error)
        }
    }
}

struct Prepared {
    path: PathBuf,
    _pins: Parent,
    _file: File,
    arguments: String,
}

// A release signature is the source of trust. Separately catch a packaging
// mistake (wrong component, ordinary desktop EXE, or an older setup that would
// ignore the update-only flag) before any request can reach Explorer. Mirror
// the bounded, non-solid zlib layout verified by packaging/windows.py.
pub(super) fn valid_package(name: &str, version: &str, data: &[u8]) -> bool {
    let Some(component) = ["cli", "gui"]
        .into_iter()
        .find(|kind| name == format!("smd-{kind}-{version}-windows-x64-setup.exe"))
    else {
        return false;
    };
    if !data.starts_with(b"MZ") || data.len() as u64 > MAX_PACKAGE {
        return false;
    }
    let Some(block) = data
        .chunks(512)
        .position(|part| part.get(4..20) == Some(b"\xef\xbe\xad\xdeNullsoftInst"))
    else {
        return false;
    };
    let (stub, payload) = data.split_at(block * 512);
    // Our Unicode NSIS host is a 32-bit Windows GUI PE. Its embedded
    // application is separately built and checked for x86-64.
    let Some(offset) = stub.get(60..64) else {
        return false;
    };
    let pe = u32::from_le_bytes(offset.try_into().unwrap()) as usize;
    let Some(header) = stub.get(pe..) else {
        return false;
    };
    if pe < 64
        || !header.starts_with(b"PE\0\0\x4c\x01")
        || header.get(24..26) != Some(b"\x0b\x01")
        || header.get(92..94) != Some(b"\x02\0")
    {
        return false;
    }
    let contains = |text: &[u8]| stub.windows(text.len()).any(|b| b == text);
    if payload.len() < 36
        || payload[0] & 1 != 0
        || !contains(b"asInvoker")
        || contains(b"requireAdministrator")
        || contains(b"highestAvailable")
    {
        return false;
    }
    let number = |i: usize| u32::from_le_bytes(payload[i..i + 4].try_into().unwrap()) as usize;
    let (size, total, flags) = (number(20), number(24), number(28));
    let stored = flags & 0x7fff_ffff;
    if !(1..=1024 * 1024).contains(&size) || total != payload.len() || stored > total - 36 {
        return false;
    }
    let bytes = &payload[32..32 + stored];
    let mut decoded = Vec::new();
    let header = if flags & 0x8000_0000 != 0 {
        let mut stream = flate2::read::DeflateDecoder::new(bytes);
        if Read::by_ref(&mut stream)
            .take(size as u64 + 1)
            .read_to_end(&mut decoded)
            .is_err()
            || stream.total_in() != stored as u64
        {
            return false;
        }
        &decoded[..]
    } else {
        bytes
    };
    header.len() == size && instructions(header, component, version)
}

fn instructions(header: &[u8], component: &str, version: &str) -> bool {
    let contains = |text: &str| {
        let token: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        header.windows(token.len()).any(|bytes| bytes == token)
    };
    let id = |kind: &str| {
        format!(
            "io.github.starkirby125918.smd.{}",
            kind.to_ascii_uppercase()
        )
    };
    contains(&id(component))
        && !contains(&id(if component == "gui" { "cli" } else { "gui" }))
        && contains(&format!("\0{version}"))
        && contains("/S /SMDUPDATE=")
        && contains(".smd-owner.ini")
        && contains("ManifestSHA256")
        && contains("IsUserAnAdmin() i.r1")
}

// Never publish a partial installer under its final content-addressed name.
// Use a temporary sibling of the cache directory: even a crash during a write
// cannot leave a stray file in the exact directory inspected by the launcher.
fn cache_file(
    base: &Path,
    path: &Path,
    write: impl FnOnce(&mut File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => return Ok(()), // prepare() pins and validates all existing bytes
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".smd-download-")
        .tempfile_in(base)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error),
    }
}

fn cache_version(name: &str) -> Option<Version> {
    let deck = name
        .strip_prefix("smd-")?
        .strip_suffix("-windows-x64-setup.exe")?;
    let version = deck
        .strip_prefix("gui-")
        .or_else(|| deck.strip_prefix("cli-"))?;
    Version::parse(version).ok()
}

/// Remove only this updater's completed installer caches that cannot be newer
/// than the running build. Locked, malformed, redirected or unrecognized entries
/// are kept for a later start or for the user to inspect.
pub(super) fn prune_cache(base: &Path, current: &Version) -> usize {
    use std::os::windows::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(base) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(hash) = name.strip_prefix("smd-update-") else {
            continue;
        };
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            continue;
        }
        let dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            continue;
        }
        let Ok(mut members) = fs::read_dir(&dir) else {
            continue;
        };
        let Some(Ok(member)) = members.next() else {
            continue;
        };
        if members.next().is_some() {
            continue;
        }
        let Ok(file) = member.file_name().into_string() else {
            continue;
        };
        let Some(version) = cache_version(&file) else {
            continue;
        };
        if version > *current {
            continue;
        }
        let Ok(info) = fs::symlink_metadata(member.path()) else {
            continue;
        };
        if !info.is_file() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            continue;
        }
        if fs::remove_dir_all(&dir).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub(super) fn prune_own_cache() -> usize {
    let Ok(current) = Version::parse(env!("CARGO_PKG_VERSION")) else {
        return 0;
    };
    let Some(base) = directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().to_owned())
    else {
        return 0;
    };
    prune_cache(&base, &current)
}

fn prepare(base: &Path, name: &str, data: &[u8], marker: &str) -> Result<Prepared, String> {
    if !valid_folder(base)
        || !name.ends_with(".exe")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || marker.len() != 64
        || !marker.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(INVALID.into());
    }
    // A signed digest names the cache. Never overwrite a pre-existing file.
    let _base = Parent::open(base)?;
    let directory = base.join(format!("smd-update-{}", sha256(data)));
    match fs::create_dir(&directory) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(io_error(e)),
    }
    let pins = Parent::open(&directory)?;
    let path = directory.join(name);
    if path.as_os_str().encode_wide().count() > 240 || path.to_str().is_none_or(|s| s.contains('%'))
    {
        return Err(INVALID.into());
    }
    cache_file(base, &path, |file| file.write_all(data)).map_err(io_error)?;
    // Hold the exact image against writes, deletion and exchange while the
    // Shell opens it. Reject other entries (including unexpected DLLs).
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .open(&path)
        .map_err(io_error)?;
    smd_platform::verify_state_file(&path).map_err(io_error)?;
    if fs::read_dir(&directory).map_err(io_error)?.count() != 1
        || file.metadata().map_err(io_error)?.len() != data.len() as u64
    {
        return Err(INVALID.into());
    }
    let mut actual = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_PACKAGE + 1)
        .read_to_end(&mut actual)
        .map_err(io_error)?;
    if actual != data {
        return Err(INVALID.into());
    }
    Ok(Prepared {
        path,
        _pins: pins,
        _file: file,
        arguments: format!("/S /SMDUPDATE={marker}"),
    })
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() }
    }
}

fn dispatch(packages: &[Prepared], version: &str) -> Result<(), String> {
    // SAFETY: fresh dedicated thread, with matching uninitialization below.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(io_error)?;
    let _apartment = Apartment;
    let desktop = Desktop::open()?;
    let shell = desktop.automation()?;
    for package in packages {
        let file = package.path.to_str().ok_or(INVALID)?;
        let name = package
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(INVALID)?;
        let source = super::feed::url(version, name);
        // SAFETY: all strings and the verified, pinned file survive both
        // calls. Respect Windows attachment policy. No bypass or runas verb.
        unsafe {
            let attachment: IAttachmentExecute =
                CoCreateInstance(&AttachmentServices, None, CLSCTX_INPROC_SERVER)
                    .map_err(io_error)?;
            attachment
                .SetLocalPath(&HSTRING::from(file))
                .map_err(io_error)?;
            attachment
                .SetSource(&HSTRING::from(source.as_str()))
                .map_err(io_error)?;
            attachment.Save().map_err(io_error)?;
        }
    }
    // Preflight both downloads under system policy before handing off either.
    for package in packages {
        let file = package.path.to_str().ok_or(INVALID)?;
        let dir = package
            .path
            .parent()
            .and_then(Path::to_str)
            .ok_or(INVALID)?;
        // SAFETY: all owned paths and handle pins outlive the COM call.
        unsafe {
            desktop.verify()?;
            shell
                .ShellExecute(
                    &BSTR::from(file),
                    &VARIANT::from(package.arguments.as_str()),
                    &VARIANT::from(dir),
                    &VARIANT::from("open"),
                    &VARIANT::from(SW_SHOWNORMAL.0),
                )
                .map_err(io_error)?;
        }
    }
    Ok(())
}

/// A successful request means that Explorer accepted the handoff. Each
/// component waits for its own image to close and commits or rolls back
/// independently. Only a later launch can observe the installed version.
pub(super) fn launch(
    version: &str,
    gui: bool,
    sync_cli: bool,
    installers: &BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let next = Version::parse(version).map_err(io_error)?;
    let items = targets(gui, sync_cli)?;
    if items.is_empty() || items.len() != installers.len() {
        return Err(INVALID.into());
    }
    let desktop = Desktop::open()?;
    let base = directories::BaseDirs::new()
        .ok_or(DESKTOP)?
        .data_local_dir()
        .to_owned();
    let mut packages = Vec::new();
    for item in &items {
        let name = format!("smd-{}-{version}-windows-x64-setup.exe", item.kind);
        let data = installers.get(&name).ok_or(INVALID)?;
        if item.kind == "cli" && gui && item.version >= next {
            continue;
        }
        if item.version >= next || !valid_package(&name, version, data) {
            return Err(INVALID.into());
        }
        packages.push(prepare(&base, &name, data, &item.marker)?);
    }
    if targets(gui, sync_cli)? != items {
        return Err(INVALID.into());
    }
    desktop.verify()?;
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .spawn_scoped(s, || dispatch(&packages, version))
            .map_err(io_error)?
            .join()
            .map_err(|_| "Update handoff stopped")?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_inventory_binds_component_version_and_image() {
        for alias in ["smd.exe", "suck-my-disk.exe", "Suck-My-Disk.EXE"] {
            assert!(matches_image("cli", alias));
            assert!(!matches_image("gui", alias));
        }
        assert!(matches_image("gui", "smd-gui.exe"));
        assert!(!matches_image("cli", "smd-gui.exe"));
        assert!(!matches_image("cli", "smd.exe.old"));
        let marker = "[Package]\r\nOwner=io.github.starkirby125918.smd.GUI\r\nVersion=0.5.0-beta.1\r\n[SHA256]\r\nsmd-gui.exe=abcd\r\n";
        let check = |s: &str| inventory(s.as_bytes(), "gui", "0.5.0-beta.1", "smd-gui.exe", "ABCD");
        assert!(check(marker));
        for changed in [
            marker.replace(".GUI", ".CLI"),
            marker.replace("0.5", "0.4"),
            marker.replace("smd-gui.exe", "smd.exe"),
            marker.replace("abcd", "efgh"),
            format!("{marker}smd-gui.exe=abcd\r\n"),
        ] {
            assert!(!check(&changed));
        }
    }

    #[test]
    fn nsis_handoff_requires_a_matching_version_component_and_guard() {
        let source = "\0io.github.starkirby125918.smd.CLI\x000.5.1\0/S /SMDUPDATE=\0.smd-owner.ini\0ManifestSHA256\0shell32::IsUserAnAdmin() i.r1\0";
        let utf16 = |s: &str| {
            s.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let data = utf16(source);
        assert!(instructions(&data, "cli", "0.5.1"));
        assert!(!instructions(&data, "gui", "0.5.1"));
        assert!(!instructions(&data, "cli", "0.5"));
        assert!(!instructions(&data, "cli", "0.5.10"));
        for token in ["/S /SMDUPDATE=", "ManifestSHA256", "IsUserAnAdmin()"] {
            assert!(!instructions(
                &utf16(&source.replace(token, "")),
                "cli",
                "0.5.1"
            ));
        }
        for size in [0, 1, 2, 510, 512, 531, 550, 920] {
            let mut truncated = vec![0; size];
            if size >= 2 {
                truncated[..2].copy_from_slice(b"MZ");
            }
            if size >= 532 {
                truncated[516..532].copy_from_slice(b"\xef\xbe\xad\xdeNullsoftInst");
            }
            assert!(!valid_package(
                "smd-cli-0.5.1-windows-x64-setup.exe",
                "0.5.1",
                &truncated
            ));
        }
    }

    #[test]
    fn update_rejects_nonlocal_and_ambiguous_install_locations() {
        assert!(valid_folder(Path::new(r"D:\Apps 目录\SuckMyDisk")));
        for folder in [
            r"C:\",
            r"\\server\Apps",
            r"\\?\C:\App",
            r"C:app",
            r"\relative",
            r"D:\Apps\..\GUI",
            r"D:\apps.\GUI",
            r"D:\Apps \GUI",
            r"C:\dir:ADS\client",
        ] {
            assert!(!valid_folder(Path::new(folder)), "{folder}");
        }
    }

    #[test]
    fn updates_require_matching_medium_interactive_shell() {
        let id = |session, user, elevated, integrity| Identity {
            sid: vec![user],
            session,
            elevated,
            integrity,
        };
        let admin = id(1, 1, true, 0x3000);
        let normal = id(1, 1, false, MEDIUM);
        assert!(matches_desktop(&admin, &normal));
        assert!(matches_desktop(&normal, &normal));
        assert!(!matches_desktop(&admin, &admin));
        for other in [
            id(1, 2, false, MEDIUM),
            id(2, 1, false, MEDIUM),
            id(0, 1, false, MEDIUM),
            id(1, 1, true, MEDIUM),
            id(1, 1, false, 0x3000),
            id(1, 1, false, 0x1000),
        ] {
            assert!(!matches_desktop(&admin, &other));
        }
        assert!(pid(HWND::default()).is_err());
        // SAFETY: GetCurrentProcess yields a process-owned pseudo-handle.
        let caller = identity(unsafe { GetCurrentProcess() }).unwrap();
        assert!(!caller.sid.is_empty());
        assert_eq!(caller.elevated, smd_platform::elevated().unwrap());
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop with medium-integrity Explorer"]
    fn native_desktop_probe_without_install() {
        // The empty list verifies the COM connection and token but cannot
        // call ShellExecute or otherwise launch any file.
        dispatch(&[], "0.5.1").unwrap();
    }

    #[test]
    fn interrupted_publication_is_retryable_and_never_clobbers_a_racing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cache");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("content.exe");
        let failure = cache_file(tmp.path(), &path, |f| {
            f.write_all(b"incomplete")?;
            Err(std::io::ErrorKind::StorageFull.into())
        });
        assert_eq!(failure.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
        cache_file(tmp.path(), &path, |f| f.write_all(b"complete")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"complete");
        let raced = dir.join("race.exe");
        cache_file(tmp.path(), &raced, |f| {
            fs::write(&raced, b"other")?;
            f.write_all(b"new")
        })
        .unwrap();
        assert_eq!(fs::read(raced).unwrap(), b"other");
    }

    #[test]
    fn handoff_pins_verified_bytes_and_never_replaces_an_existing_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path();
        let name = "smd-gui-0.5.1-windows-x64-setup.exe";
        let marker = "a".repeat(64);
        let data = b"not executable";
        let ready = prepare(cache, name, data, &marker).unwrap();
        let path = ready.path.clone();
        assert_eq!(ready.arguments, format!("/S /SMDUPDATE={marker}"));
        assert!(fs::write(&path, b"changed").is_err());
        assert!(fs::rename(&path, cache.join("other")).is_err());
        assert_eq!(fs::read(&path).unwrap(), data);
        drop(ready);
        assert!(prepare(cache, name, data, &marker).is_ok());
        let other = path.with_file_name("unknown.dll");
        fs::write(&other, b"fixture").unwrap();
        assert!(prepare(cache, name, data, &marker).is_err());
        fs::remove_file(&other).unwrap();
        fs::hard_link(&path, cache.join("alias")).unwrap();
        assert!(prepare(cache, name, data, &marker).is_err());
        fs::remove_file(cache.join("alias")).unwrap();
        let changed = vec![b'?'; data.len()];
        fs::write(&path, &changed).unwrap();
        assert!(prepare(cache, name, data, &marker).is_err());
        assert_eq!(fs::read(&path).unwrap(), changed);
        assert!(prepare(cache, "../untrusted.exe", data, &marker).is_err());
        assert!(prepare(cache, name, data, "/D=redirect").is_err());
    }
}

#[cfg(test)]
mod housekeeping_tests {
    use super::*;

    fn write_cache(base: &Path, kind: &str, version: &str, data: &[u8]) -> PathBuf {
        let dir = base.join(format!("smd-update-{}", sha256(data)));
        fs::create_dir(&dir).unwrap();
        let name = format!("smd-{kind}-{version}-windows-x64-setup.exe");
        fs::write(dir.join(name), data).unwrap();
        dir
    }

    #[test]
    fn pruning_keeps_newer_unknown_malformed_and_unrelated_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let current = Version::parse("0.5.0").unwrap();
        let old = write_cache(base, "cli", "0.4.1", b"old-cli");
        let same = write_cache(base, "gui", "0.5.0", b"same-gui");
        let prerelease = write_cache(base, "gui", "0.5.0-beta.2", b"pre-gui");
        let newer = write_cache(base, "gui", "0.5.1", b"new-gui");
        let future = write_cache(base, "cli", "0.6.0-beta.1", b"future-cli");
        let unrelated = base.join("smd-update-notes");
        fs::create_dir(&unrelated).unwrap();
        fs::write(
            unrelated.join("smd-gui-0.1.0-windows-x64-setup.exe"),
            b"keep",
        )
        .unwrap();
        let bad_hash = base.join(format!("smd-update-{}", "A".repeat(64)));
        fs::create_dir(&bad_hash).unwrap();
        fs::write(
            bad_hash.join("smd-gui-0.1.0-windows-x64-setup.exe"),
            b"keep",
        )
        .unwrap();
        let extra = base.join(format!("smd-update-{}", sha256(b"extra")));
        fs::create_dir(&extra).unwrap();
        fs::write(extra.join("smd-gui-0.1.0-windows-x64-setup.exe"), b"keep").unwrap();
        fs::write(extra.join("user.txt"), b"keep").unwrap();
        let malformed = base.join(format!("smd-update-{}", sha256(b"malformed")));
        fs::create_dir(&malformed).unwrap();
        fs::write(
            malformed.join("smd-gui-preview-windows-x64-setup.exe"),
            b"keep",
        )
        .unwrap();
        assert_eq!(prune_cache(base, &current), 3);
        for gone in [&old, &same, &prerelease] {
            assert!(!gone.exists(), "{gone:?}");
        }
        for kept in [&newer, &future, &unrelated, &bad_hash, &extra, &malformed] {
            assert!(kept.is_dir(), "{kept:?}");
        }
        assert_eq!(prune_cache(&base.join("missing"), &current), 0);
    }

    #[test]
    fn pruned_cache_waits_when_the_original_installer_handle_is_still_open() {
        let tmp = tempfile::tempdir().unwrap();
        let current = Version::parse("0.5.0").unwrap();
        let locked = write_cache(tmp.path(), "gui", "0.4.2", b"running-installer");
        let program = locked.join("smd-gui-0.4.2-windows-x64-setup.exe");
        let pin = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&program)
            .unwrap();
        assert_eq!(prune_cache(tmp.path(), &current), 0);
        assert!(program.is_file(), "an in-use installer must survive");
        drop(pin);
        assert_eq!(prune_cache(tmp.path(), &current), 1);
        assert!(!locked.exists());
    }
}
