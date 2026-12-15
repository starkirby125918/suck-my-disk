//! One item per Shell operation. PreDeleteItem is the veto point; post-operation
//! checks can only report what happened and must never trigger a second attempt.
use super::{Directory, Volume, excluded, identity, local_path, open, sizes};
use smd_core::Node;
use std::ffi::OsString;
use std::io;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::MetadataExt,
};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_NO_CONNECTED_ELEMENTS, FOF_NOERRORUI, FOF_NORECURSEREPARSE, FOF_SILENT,
    FOF_WANTNUKEWARNING, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHCreateItemFromParsingName, SHQUERYRBINFO, SHQueryRecycleBinW, SIGDN_FILESYSPATH,
    TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;
use windows_core::{HRESULT, PCWSTR, Ref, Result as ComResult, implement};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

const QUEUED: u8 = 0;
const VERIFIED: u8 = 1;
const RECYCLED: u8 = 2;
const FAILED: u8 = 3;

// UAC may have selected a different administrator account. The desktop
// process and our process must refer to the same interactive user's bin.
struct DesktopMatch {
    caller: u32,
    shell: u32,
    same_sid: bool,
}

fn desktop_match() -> Option<DesktopMatch> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::HANDLE,
        Security::{
            EqualSid, GetTokenInformation, IsValidSid, TOKEN_QUERY, TOKEN_USER, TokenSessionId,
            TokenUser,
        },
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
        UI::WindowsAndMessaging::GetWindowThreadProcessId,
    };

    // TOKEN_USER holds a pointer into its output buffer. Keep the two
    // pointer-aligned buffers in the caller until EqualSid has returned.
    fn session(process: HANDLE, user: &mut [usize; 32]) -> Option<u32> {
        let mut raw = std::ptr::null_mut();
        let mut id = 0u32;
        let mut len = 0;
        // SAFETY: process is live. We own only the returned query token.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
            return None;
        }
        // SAFETY: OpenProcessToken succeeded. Both output buffers are writable
        // and aligned, and the API rejects an insufficient buffer size.
        unsafe {
            let token = OwnedHandle::from_raw_handle(raw);
            if GetTokenInformation(
                token.as_raw_handle(),
                TokenSessionId,
                (&raw mut id).cast(),
                size_of_val(&id) as u32,
                &mut len,
            ) == 0
                || GetTokenInformation(
                    token.as_raw_handle(),
                    TokenUser,
                    user.as_mut_ptr().cast(),
                    size_of_val(user) as u32,
                    &mut len,
                ) == 0
            {
                return None;
            }
        }
        Some(id)
    }

    let mut caller_user = [0usize; 32];
    let mut shell_user = [0usize; 32];
    let mut pid = 0;
    let mut final_pid = 0;
    // SAFETY: the window handle is borrowed. OpenProcess returns a new handle
    // on success. Both TokenUser calls must succeed before accessing the SIDs.
    unsafe {
        let window = GetShellWindow();
        if window.0.is_null() || GetWindowThreadProcessId(window.0, &mut pid) == 0 || pid == 0 {
            return None;
        }
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return None;
        }
        let process = OwnedHandle::from_raw_handle(raw);
        let caller = session(GetCurrentProcess(), &mut caller_user)?;
        let shell = session(process.as_raw_handle(), &mut shell_user)?;
        let left = (*caller_user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let right = (*shell_user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if left.is_null()
            || right.is_null()
            || IsValidSid(left) == 0
            || IsValidSid(right) == 0
            || GetShellWindow() != window
            || GetWindowThreadProcessId(window.0, &mut final_pid) == 0
            || final_pid != pid
        {
            return None;
        }
        Some(DesktopMatch {
            caller,
            shell,
            same_sid: EqualSid(left, right) != 0,
        })
    }
}

fn check_desktop(
    elevated: Option<bool>,
    query: impl FnOnce() -> Option<DesktopMatch>,
) -> io::Result<()> {
    match elevated {
        Some(false) => Ok(()),
        Some(true)
            if query().is_some_and(|m| m.same_sid && m.caller != 0 && m.caller == m.shell) =>
        {
            Ok(())
        }
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cannot confirm the desktop user's Recycle Bin. Run the smd CLI as the current user without elevation. / 无法确认当前桌面用户的回收站。请以当前用户身份在普通终端运行 smd 命令行。",
        )),
    }
}

fn require_desktop() -> io::Result<()> {
    check_desktop(super::elevated().ok(), desktop_match)
}

fn veto() -> ComResult<()> {
    Err(E_ABORT.into())
}

#[derive(Default)]
struct Receipt(AtomicU8);

impl Receipt {
    fn pre(&self, flags: u32, exact: bool) -> ComResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0
            || !exact
            || self
                .0
                .compare_exchange(QUEUED, VERIFIED, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            self.0.store(FAILED, Ordering::SeqCst);
            return veto();
        }
        Ok(())
    }

    fn post(&self, result: HRESULT, has_recycled_item: bool) -> ComResult<()> {
        if result.is_err()
            || !has_recycled_item
            || self
                .0
                .compare_exchange(VERIFIED, RECYCLED, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            self.0.store(FAILED, Ordering::SeqCst);
            return veto();
        }
        Ok(())
    }

    fn finish(&self, aborted: bool) -> ComResult<()> {
        if aborted || self.0.load(Ordering::SeqCst) != RECYCLED {
            return veto();
        }
        Ok(())
    }
}

fn expected(node: &Node, serial: u64) -> io::Result<bool> {
    let path = local_path(&node.path)?;
    let file = open(&path)?;
    let meta = file.metadata()?;
    if excluded(meta.file_attributes()) || node.is_dir != meta.is_dir() {
        return Ok(false);
    }
    let id = identity(&file)?;
    let details = sizes(&file)?;
    let modified = (meta.last_write_time() / 10_000_000) as i64 - 11_644_473_600;
    Ok(id.VolumeSerialNumber == serial
        && u128::from_le_bytes(id.FileId.Identifier) == node.id
        && u64::from(details.NumberOfLinks) == node.links
        && if node.is_dir {
            modified <= node.modified
        } else {
            meta.is_file() && meta.len() == node.logical && modified == node.modified
        })
}

fn shell_path(item: &IShellItem) -> ComResult<PathBuf> {
    // SAFETY: the Shell returns a NUL-terminated COM allocation. Copy the UTF-16
    // code units while it is live, then release it with the matching allocator.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.as_ptr().cast()));
        Ok(path.into())
    }
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    node: Node,
    serial: u64,
    receipt: Arc<Receipt>,
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> ComResult<()> {
        let exact = item
            .ok()
            .and_then(shell_path)
            .is_ok_and(|path| path == self.node.path)
            && require_desktop().is_ok()
            && expected(&self.node, self.serial).unwrap_or(false);
        self.receipt.pre(flags, exact)
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        result: HRESULT,
        new_item: Ref<IShellItem>,
    ) -> ComResult<()> {
        self.receipt.post(result, !new_item.is_null())
    }
    fn StartOperations(&self) -> ComResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, hr: HRESULT) -> ComResult<()> {
        if hr.is_err() {
            self.receipt.0.store(FAILED, Ordering::SeqCst);
        }
        hr.ok()
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> ComResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> ComResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> ComResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> ComResult<()> {
        Ok(())
    }

    // No other kind of operation is authorized on this sink.
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> ComResult<()> {
        veto()
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> ComResult<()> {
        veto()
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> ComResult<()> {
        veto()
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> ComResult<()> {
        veto()
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> ComResult<()> {
        veto()
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> ComResult<()> {
        veto()
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> ComResult<()> {
        veto()
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> ComResult<()> {
        veto()
    }
}

fn supported(path: &Path) -> bool {
    if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        || path.as_os_str().encode_wide().count() >= 260
        || path.components().any(|part| match part {
            Component::Normal(s) => s
                .to_str()
                .is_none_or(|s| s.ends_with([' ', '.']) || s.contains(':')),
            Component::ParentDir => true,
            _ => false,
        })
    {
        return false;
    }
    let Some(root) = path.ancestors().last() else {
        return false;
    };
    let wide: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut fs = [0u16; 32];
    // SAFETY: the root string is terminated. The only output buffer is writable
    // for the specified number of wide characters. No Shell operation is queued.
    unsafe {
        !GetShellWindow().0.is_null()
            && GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED
            && GetVolumeInformationW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            ) != 0
            && fs.starts_with(&[78, 84, 70, 83, 0]) // NTFS
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only on successful CoInitializeEx, dropped on the same thread.
        unsafe { CoUninitialize() }
    }
}

fn perform(node: Node, serial: u64) -> ComResult<()> {
    let wide: Vec<_> = node.path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: this is a private STA thread. Every COM object is dropped
    // before Apartment, and the UTF-16 path stays alive until the call ends.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOFX_ADDUNDORECORD
                | FOFX_EARLYFAILURE
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING
                | FOF_NO_CONNECTED_ELEMENTS
                | FOF_NORECURSEREPARSE,
        )?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
        if shell_path(&item)? != node.path {
            return veto();
        }
        let receipt = Arc::new(Receipt::default());
        let sink: IFileOperationProgressSink = Sink {
            node,
            serial,
            receipt: receipt.clone(),
        }
        .into();
        op.DeleteItem(&item, &sink)?;
        let performed = op.PerformOperations();
        let aborted = op.GetAnyOperationsAborted()?;
        performed?;
        receipt.finish(aborted.as_bool())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BinSettings {
    policy_disabled: bool,
    nuke_on_delete: bool,
    max_capacity_mb: Option<u32>,
    volume_bytes: u64,
    used_bytes: u64,
}

fn bin_capacity(settings: &BinSettings) -> u64 {
    match settings.max_capacity_mb {
        Some(mb) => u64::from(mb).saturating_mul(1024 * 1024),
        None => {
            // Windows uses 5% for volumes above 40 GiB and 10% otherwise.
            let percent = if settings.volume_bytes > 40 * 1024 * 1024 * 1024 {
                5
            } else {
                10
            };
            settings.volume_bytes.saturating_mul(percent) / 100
        }
    }
}

fn check_bin_capacity(required: u64, settings: &BinSettings) -> io::Result<()> {
    if settings.policy_disabled {
        return Err(io::Error::other(
            "Recycle Bin is disabled by policy; nothing was deleted / 回收站已被策略禁用，未删除任何文件",
        ));
    }
    if settings.nuke_on_delete {
        return Err(io::Error::other(
            "Recycle Bin is disabled for this volume; nothing was deleted / 此卷已禁用回收站，未删除任何文件",
        ));
    }
    let capacity = bin_capacity(settings);
    if capacity == 0 {
        return Err(io::Error::other(
            "Recycle Bin has zero capacity; nothing was deleted / 回收站容量为零，未删除任何文件",
        ));
    }
    let available = capacity.saturating_sub(settings.used_bytes);
    if settings.used_bytes >= capacity || required > available {
        return Err(io::Error::other(format!(
            "Target is too large for the Recycle Bin ({required} bytes needed, {available} of {capacity} bytes available); nothing was deleted / 目标超出回收站容量（需要 {required} 字节，剩余 {available}/{capacity} 字节），未删除任何文件"
        )));
    }
    Ok(())
}

fn reg_dword(subkey: &str, name: &str) -> io::Result<Option<u32>> {
    let subkey: Vec<u16> = subkey.encode_utf16().chain([0]).collect();
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: both strings are NUL-terminated and the output buffer is exactly
    // one DWORD. RegGetValueW returns a Win32 error code, not an HRESULT.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            (&raw mut value).cast::<std::ffi::c_void>(),
            &raw mut size,
        )
    };
    if result == 2 {
        return Ok(None); // ERROR_FILE_NOT_FOUND
    }
    if result != 0 || size != size_of::<u32>() as u32 {
        return Err(io::Error::other(format!(
            "Cannot read Recycle Bin setting (Windows error {result})"
        )));
    }
    Ok(Some(value))
}

fn volume_guid(root: &Path) -> io::Result<String> {
    let mut mount: Vec<u16> = root.as_os_str().encode_wide().collect();
    if !mount.ends_with(&[u16::from(b'\\')]) {
        mount.push(u16::from(b'\\'));
    }
    mount.push(0);
    let mut name = [0u16; 64];
    // SAFETY: mount is NUL-terminated; name is a writable 64 UTF-16 buffer.
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = name
        .iter()
        .position(|&unit| unit == 0)
        .ok_or_else(|| io::Error::other("Volume name has no terminator"))?;
    let text = String::from_utf16_lossy(&name[..len]);
    let start = text
        .find('{')
        .ok_or_else(|| io::Error::other("Volume name has no GUID"))?;
    let tail = &text[start..];
    let end = tail
        .find('}')
        .ok_or_else(|| io::Error::other("Volume name has no GUID end"))?;
    Ok(tail[..=end].to_owned())
}

fn check_recycle_bin(path: &Path, required: u64) -> io::Result<()> {
    let root = path
        .ancestors()
        .last()
        .filter(|root| {
            matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "path has no local drive root"))?;
    let guid = volume_guid(root)?;
    let volume_key = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\{guid}"
    );
    let policy_disabled = reg_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer",
        "NoRecycleFiles",
    )?
    .unwrap_or(0)
        != 0;
    let nuke_on_delete = reg_dword(&volume_key, "NukeOnDelete")?.unwrap_or(0) != 0;
    let max_capacity_mb = reg_dword(&volume_key, "MaxCapacity")?;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut total = 0u64;
    // SAFETY: wide is NUL-terminated; only the total-bytes pointer is non-null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            &raw mut total,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: an STA was initialized by recycle() on this fresh worker thread;
    // wide is the drive root and info is initialized with its own byte size.
    unsafe { SHQueryRecycleBinW(PCWSTR(wide.as_ptr()), &raw mut info) }.map_err(|err| {
        io::Error::other(format!(
            "Cannot query the Recycle Bin; nothing was deleted / 无法查询回收站，未删除任何文件: {err}"
        ))
    })?;
    let used_bytes = u64::try_from(info.i64Size).map_err(|_| {
        io::Error::other("Recycle Bin returned a negative size; nothing was deleted")
    })?;
    check_bin_capacity(
        required,
        &BinSettings {
            policy_disabled,
            nuke_on_delete,
            max_capacity_mb,
            volume_bytes: total,
            used_bytes,
        },
    )
}

pub(crate) fn recycle(volume: &Volume, _parent: &Directory, node: &Node) -> io::Result<()> {
    require_desktop()?;
    if !supported(&node.path) || !expected(node, volume.serial)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot ensure a recoverable Shell operation",
        ));
    }
    let required = node.logical.max(node.bytes);
    let path = node.path.clone();
    let (node, serial) = (node.clone(), volume.serial);
    std::thread::Builder::new()
        .spawn(move || -> io::Result<()> {
            // SAFETY: fresh worker thread; the Apartment guard balances this STA.
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            initialized.ok().map_err(|err| {
                io::Error::other(format!(
                    "Cannot initialize Recycle Bin capacity check: {err}"
                ))
            })?;
            let apartment = Apartment;
            check_recycle_bin(&path, required)?;
            drop(apartment);
            perform(node, serial).map_err(|err| {
                io::Error::other(format!(
                    "Shell recycling failed or was not confirmed: {err}"
                ))
            })
        })?
        .join()
        .map_err(|_| io::Error::other("Shell operation did not finish"))?
}

// The Shell returns a virtual item. Its public interface does not provide
// an atomic conditional rename by identity with a no-replace guarantee.
// Never infer a payload location or write into the private Recycle Bin layout.
pub(crate) fn restore(
    _: &Path,
    _: &crate::RecycleReceipt,
    _: bool,
    _: &std::sync::atomic::AtomicBool,
) -> io::Result<crate::RestoreStatus> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Open the Windows Recycle Bin and choose Restore for the original path. / 请在 Windows 回收站中核对原路径后选择“还原”。",
    ))
}

pub(crate) fn open_trash() -> io::Result<()> {
    require_desktop()?;
    launch(View::Trash)
}
pub(crate) fn open_apps() -> io::Result<()> {
    launch(View::Apps)
}

enum View {
    Trash,
    Apps,
}

fn launch(view: View) -> io::Result<()> {
    use windows::Win32::UI::Shell::{
        FOLDERID_RecycleBinFolder, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC,
        SHELLEXECUTEINFOW, SHGetKnownFolderIDList, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    std::thread::Builder::new()
        .spawn(move || -> ComResult<()> {
            // SAFETY: use a fresh STA, a PIDL provided by the Shell and the fixed
            // open verb. Hold that allocation until ShellExecuteExW has returned.
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let _apartment = Apartment;
                if GetShellWindow().0.is_null() {
                    return veto();
                }
                let mut open = SHELLEXECUTEINFOW {
                    cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
                    lpVerb: windows_core::w!("open"),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                if matches!(view, View::Apps) {
                    open.lpFile = windows_core::w!("ms-settings:appsfeatures");
                    return ShellExecuteExW(&mut open);
                }
                let pidl = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None)?;
                if pidl.is_null() {
                    return veto();
                }
                open.fMask |= SEE_MASK_IDLIST;
                open.lpIDList = pidl.cast();
                let result = ShellExecuteExW(&mut open);
                CoTaskMemFree(Some(pidl.cast()));
                result
            }
        })?
        .join()
        .map_err(|_| io::Error::other("Shell thread stopped"))?
        .map_err(|_| {
            io::Error::other(
                "Could not open the Windows system view. / 无法打开 Windows 系统窗口。",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    const RECYCLE: u32 = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;
    #[test]
    fn elevated_recycling_requires_same_sid_and_interactive_desktop_session() {
        let ordinary = || panic!("No desktop identity lookup for ordinary sessions");
        assert!(check_desktop(Some(false), ordinary).is_ok());
        assert!(check_desktop(None, ordinary).is_err());
        assert!(check_desktop(Some(true), || None).is_err());
        for (caller, shell, same_sid, allowed) in [
            (3, 3, true, true),
            (3, 3, false, false),
            (3, 4, true, false),
            (3, 0, true, false),
            (0, 0, true, false),
        ] {
            let result = check_desktop(Some(true), || {
                Some(DesktopMatch {
                    caller,
                    shell,
                    same_sid,
                })
            });
            assert_eq!(result.is_ok(), allowed);
            if let Err(error) = result {
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                assert!(error.to_string().contains("smd CLI"));
                assert!(error.to_string().contains("当前用户"));
            }
        }
    }
    #[test]
    fn fabricated_receipt_cannot_trigger_shell_operations() {
        let fake: crate::RecycleReceipt =
            serde_json::from_value(serde_json::json!({"original":"fake-path"})).unwrap();
        for action in [crate::validate_restore, crate::restore] {
            assert_eq!(
                action(Path::new("."), &fake).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
        }
        assert!(
            serde_json::from_value::<crate::RecycleReceipt>(
                serde_json::json!({"original":"fake","target":"foreign"})
            )
            .is_err()
        );
    }
    #[test]
    fn veto_before_irreversible_or_unexpected_operations() {
        for (flags, expected) in [(0, true), (RECYCLE, false)] {
            let receipt = Receipt::default();
            assert!(receipt.pre(flags, expected).is_err());
            assert!(receipt.finish(false).is_err());
        }
    }
    #[test]
    fn successful_hresult_alone_does_not_prove_recycling() {
        for (hr, destination, aborted) in [
            (E_ABORT, true, false),
            (HRESULT(0), false, false),
            (HRESULT(0), true, true),
        ] {
            let receipt = Receipt::default();
            receipt.pre(RECYCLE, true).unwrap();
            let _ = receipt.post(hr, destination);
            assert!(receipt.finish(aborted).is_err());
        }
        let receipt = Receipt::default();
        assert!(receipt.finish(false).is_err());
        receipt.pre(RECYCLE, true).unwrap();
        receipt.post(HRESULT(0), true).unwrap();
        assert!(receipt.finish(false).is_ok());
        assert!(receipt.pre(RECYCLE, true).is_err());
    }
    #[test]
    fn oversized_or_disabled_recycle_bins_refuse_before_shell() {
        let base = BinSettings {
            policy_disabled: false,
            nuke_on_delete: false,
            max_capacity_mb: Some(1),
            volume_bytes: 100 * 1024 * 1024 * 1024,
            used_bytes: 0,
        };
        assert!(check_bin_capacity(1024 * 1024, &base).is_ok());
        let err = check_bin_capacity(1024 * 1024 + 1, &base).unwrap_err();
        assert!(err.to_string().contains("too large"));
        assert!(err.to_string().contains("nothing was deleted"));
        assert!(
            check_bin_capacity(
                512 * 1024,
                &BinSettings {
                    used_bytes: 512 * 1024,
                    ..base
                }
            )
            .is_ok()
        );
        assert!(
            check_bin_capacity(
                512 * 1024 + 1,
                &BinSettings {
                    used_bytes: 512 * 1024,
                    ..base
                }
            )
            .is_err()
        );
        assert!(
            check_bin_capacity(
                1,
                &BinSettings {
                    policy_disabled: true,
                    ..base
                }
            )
            .unwrap_err()
            .to_string()
            .contains("policy")
        );
        assert!(
            check_bin_capacity(
                1,
                &BinSettings {
                    nuke_on_delete: true,
                    ..base
                }
            )
            .unwrap_err()
            .to_string()
            .contains("disabled for this volume")
        );
        assert!(
            check_bin_capacity(
                1,
                &BinSettings {
                    max_capacity_mb: Some(0),
                    ..base
                }
            )
            .is_err()
        );
        assert!(
            check_bin_capacity(
                1,
                &BinSettings {
                    used_bytes: u64::MAX,
                    ..base
                }
            )
            .is_err()
        );
        let small = BinSettings {
            max_capacity_mb: None,
            volume_bytes: 30 * 1024 * 1024 * 1024,
            used_bytes: 0,
            ..base
        };
        assert_eq!(bin_capacity(&small), 3 * 1024 * 1024 * 1024u64);
        assert!(check_bin_capacity(3 * 1024 * 1024 * 1024u64, &small).is_ok());
        assert!(check_bin_capacity(3 * 1024 * 1024 * 1024u64 + 1, &small).is_err());
        let large = BinSettings {
            max_capacity_mb: None,
            volume_bytes: 100 * 1024 * 1024 * 1024,
            used_bytes: 0,
            ..base
        };
        assert_eq!(bin_capacity(&large), 5 * 1024 * 1024 * 1024u64);
        assert!(check_bin_capacity(5 * 1024 * 1024 * 1024u64, &large).is_ok());
        assert!(check_bin_capacity(5 * 1024 * 1024 * 1024u64 + 1, &large).is_err());
    }
}
