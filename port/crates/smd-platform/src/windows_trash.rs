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
    IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;
use windows_core::{HRESULT, PCWSTR, Ref, Result as ComResult, implement};
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

const QUEUED: u8 = 0;
const VERIFIED: u8 = 1;
const RECYCLED: u8 = 2;
const FAILED: u8 = 3;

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

pub(crate) fn recycle(volume: &Volume, _parent: &Directory, node: &Node) -> io::Result<()> {
    if !supported(&node.path) || !expected(node, volume.serial)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot ensure a recoverable Shell operation",
        ));
    }
    let (node, serial) = (node.clone(), volume.serial);
    std::thread::Builder::new()
        .spawn(move || perform(node, serial))?
        .join()
        .map_err(|_| io::Error::other("Shell operation did not finish"))?
        .map_err(|err| {
            io::Error::other(format!(
                "Shell recycling failed or was not confirmed: {err}"
            ))
        })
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
}
