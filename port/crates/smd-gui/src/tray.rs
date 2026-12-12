use tauri::{
    AppHandle, Manager, Wry,
    menu::{Menu, MenuItem},
    tray::{TrayIcon, TrayIconBuilder},
};

pub struct Tray {
    _icon: TrayIcon,
    label: MenuItem<Wry>,
    open: MenuItem<Wry>,
}

impl Tray {
    pub fn install(app: &AppHandle) -> tauri::Result<()> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return Ok(());
        }
        let Some(icon) = app.default_window_icon() else {
            return Ok(());
        };
        let label = MenuItem::with_id(app, "space", "SuckMyDisk", false, None::<&str>)?;
        let open = MenuItem::with_id(app, "open", "Open SuckMyDisk", true, None::<&str>)?;
        let menu = Menu::with_items(app, &[&label, &open])?;
        let tray = TrayIconBuilder::new()
            .icon(icon.clone())
            .menu(&menu)
            .tooltip("SuckMyDisk")
            .show_menu_on_left_click(true)
            .on_menu_event(|app, event| {
                if event.id().as_ref() == "open"
                    && let Some(main) = app.get_webview_window("main")
                {
                    let _ = main.show();
                    let _ = main.unminimize();
                    let _ = main.set_focus();
                }
            })
            .build(app)?;
        app.manage(Self {
            _icon: tray,
            label,
            open,
        });
        Ok(())
    }

    pub fn update(&self, free: Option<u64>, zh: bool) {
        let prefix = if zh {
            "卷可用空间"
        } else {
            "Free on volume"
        };
        let value = free
            .map(|n| format!("{prefix} · {:.1} GB", n as f64 / 1e9))
            .unwrap_or_else(|| "SuckMyDisk".to_owned());
        let _ = self.label.set_text(value);
        let _ = self.open.set_text(if zh {
            "打开 SuckMyDisk"
        } else {
            "Open SuckMyDisk"
        });
    }
}
