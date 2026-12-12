//! Registry labels are hints for already indexed, in-scope directories. Never
//! read an uninstall string or interpret registry data as an action.
use super::*;

#[cfg(windows)]
pub(super) fn entries(ctx: &Context<'_>) -> Vec<(PathBuf, String)> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::*;

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: this handle came from a successful RegOpenKeyExW.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }
    fn read(key: &Key, sub: &[u16], label: &str) -> Option<String> {
        let name = wide(label);
        let mut text = [0u16; 2048];
        let mut bytes = size_of_val(&text) as u32;
        // SAFETY: both names end with NUL. The destination capacity is in bytes.
        let status = unsafe {
            RegGetValueW(
                key.0,
                sub.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                text.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != 0 || bytes < 4 || !bytes.is_multiple_of(2) {
            return None;
        }
        let value = String::from_utf16(text.get(..bytes as usize / 2 - 1)?).ok()?;
        (!value.trim().is_empty() && !value.chars().any(char::is_control)).then_some(value)
    }
    let root = &ctx.index.root;
    let home = directories::BaseDirs::new();
    if !home.as_ref().is_some_and(|d| d.home_dir() == root) && root.parent().is_some() {
        return Vec::new();
    }
    let mut out = vec![];
    let path = wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall");
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut raw = null_mut();
            // SAFETY: a valid predefined hive, NUL-terminated path and valid output pointer.
            if unsafe { RegOpenKeyExW(hive, path.as_ptr(), 0, KEY_READ | view, &mut raw) } != 0 {
                continue;
            }
            let key = Key(raw);
            for i in 0..8192 {
                let mut sub = [0u16; 256];
                let mut len = sub.len() as u32;
                // SAFETY: RegEnumKeyExW accepts the name capacity in UTF-16 units.
                let status = unsafe {
                    RegEnumKeyExW(
                        key.0,
                        i,
                        sub.as_mut_ptr(),
                        &mut len,
                        null(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                if status != 0 || len as usize >= sub.len() {
                    break;
                }
                sub[len as usize] = 0;
                let Some(location) = read(&key, &sub, "InstallLocation") else {
                    continue;
                };
                let path = PathBuf::from(location);
                if !path.starts_with(root) || !ctx.node(&path).is_some_and(|n| n.is_dir) {
                    continue;
                }
                if let Some(name) = read(&key, &sub, "DisplayName") {
                    out.push((path, name));
                }
            }
        }
    }
    out
}

pub(super) fn decorate(ctx: &Context<'_>, apps: &mut Vec<Thing>, entries: Vec<(PathBuf, String)>) {
    let mut by_path = BTreeMap::<PathBuf, HashSet<String>>::new();
    for (path, title) in entries {
        if !ctx.visible(&path)
            || path == ctx.index.root
            || !path.is_absolute()
            || !ctx.node(&path).is_some_and(|n| n.is_dir)
            || title.trim().is_empty()
            || title.chars().any(char::is_control)
        {
            continue;
        }
        let Some(parent) = path.parent() else {
            continue;
        };
        if !(parent.ends_with("Program Files")
            || parent.ends_with("Program Files (x86)")
            || parent.ends_with("AppData/Local/Programs"))
        {
            continue;
        }
        by_path.entry(path).or_default().insert(title);
    }
    for (path, labels) in by_path {
        let existing = apps
            .iter_mut()
            .find(|a| a.path.as_deref().map(Path::new) == Some(&path));
        if labels.len() != 1 {
            if let Some(app) = existing {
                for row in &mut app.items {
                    row.app = None;
                }
            }
            continue;
        }
        let title = labels.into_iter().next().expect("one label");
        if title.to_lowercase().starts_with("suckmydisk") {
            continue;
        }
        if let Some(app) = existing {
            app.title = title;
        } else if let Some(dir) = ctx.node(&path) {
            let row = item(
                format!("apps:uninstall:{}", key(&path)),
                title.clone(),
                dir,
                ctx.t(
                    "仅显示已注册程序。请在 Windows 设置中管理",
                    "Registered application. Manage it in Windows Settings.",
                ),
            );
            apps.push(thing(
                "app",
                format!("apps:{}", key(&path)),
                title,
                Some(&path),
                dir.bytes,
                vec![row],
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicBool;
    #[test]
    fn registry_labels_are_read_only_and_limited_to_indexed_install_locations() {
        let f = tempfile::tempdir().unwrap();
        let installed = f.path().join("Program Files/Studio");
        fs::create_dir_all(&installed).unwrap();
        let index = smd_platform::index(f.path(), 1, &AtomicBool::new(false)).unwrap();
        let ctx = Context::new(&index, 30, false, false, 0);
        let mut apps = Vec::new();
        decorate(
            &ctx,
            &mut apps,
            vec![
                (installed.clone(), "Example Studio".into()),
                (f.path().join("absent"), "Absent".into()),
                (f.path().join("../outside"), "Other".into()),
            ],
        );
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].title, "Example Studio");
        assert_eq!(apps[0].items[0].action, Action::None);
        assert!(!apps[0].items[0].preselected);
    }
}
