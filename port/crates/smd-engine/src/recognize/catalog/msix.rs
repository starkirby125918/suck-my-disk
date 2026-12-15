//! Read-only enumeration of the calling user's MSIX/Store packages through the
//! WinRT PackageManager. No package path, uninstall command or registry string
//! from the caller is accepted, and this module never modifies packages.
use crate::model::{Action, Item, Thing, Tier};

pub(super) fn apps(zh: bool) -> Vec<Thing> {
    use windows::Management::Deployment::PackageManager;
    use windows::core::HSTRING;

    let Ok(manager) = PackageManager::new() else {
        return Vec::new();
    };
    // An empty SID limits the query to packages registered for this process's
    // user. It is a read-only lookup; no other user's packages are requested.
    let Ok(packages) = manager.FindPackagesByUserSecurityId(&HSTRING::new()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for package in &packages {
        if package.IsFramework().unwrap_or(true) || package.IsResourcePackage().unwrap_or(true) {
            continue;
        }
        let Ok(id) = package.Id() else { continue };
        let Ok(full) = id.FullName().map(|s| s.to_string()) else {
            continue;
        };
        if full.is_empty() || full.len() > 512 || full.chars().any(char::is_control) {
            continue;
        }
        let title = package
            .DisplayName()
            .map(|s| s.to_string())
            .ok()
            .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            .unwrap_or_else(|| full.clone());
        let reason = if zh {
            "Windows 当前用户的 MSIX/Store 应用。请在系统“已安装的应用”或应用自身的管理器中卸载；本版本不直接卸载 MSIX 包。".to_owned()
        } else {
            "MSIX/Store application for the current Windows user. Uninstall it from Windows Installed apps or the app's own manager; this version does not remove MSIX packages directly.".to_owned()
        };
        let mut row = Item {
            id: format!("msix:uninstall:{full}"),
            label: title.clone(),
            path: None,
            bytes: 0,
            tier: Tier::Guide,
            action: Action::None,
            preselected: false,
            reason,
            ..Item::default()
        };
        row.app = Some(full.clone());
        out.push(Thing {
            id: format!("msix:{full}"),
            kind: "app".into(),
            title,
            items: vec![row],
            ..Thing::default()
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msix_listing_is_read_only_and_well_formed() {
        let rows = apps(false);
        eprintln!("MSIX_PROBE_ROWS={}", rows.len());
        for thing in &rows {
            assert_eq!(thing.kind, "app");
            assert!(thing.id.starts_with("msix:"));
            assert_eq!(thing.items.len(), 1);
            let row = &thing.items[0];
            assert!(matches!(row.action, Action::None));
            assert_eq!(row.tier, Tier::Guide);
            assert!(!row.preselected);
            assert!(row.path.is_none());
        }
    }
}
