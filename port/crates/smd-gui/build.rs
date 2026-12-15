fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&[
        "scan",
        "refresh_events",
        "choose_folder",
        "volumes",
        "inspect_volume",
        "listing",
        "records",
        "preview",
        "discard_preview",
        "confirm",
        "cancel",
        "set_demo",
        "monitor",
        "check_update",
        "online_update",
        "stage_update",
        "new_scan",
        "clear_recent",
        "scan_home",
        "scan_recent",
        "open_system",
        "journal",
        "restore_entry",
        "request_close",
    ]);
    // Tauri 2.8 links its default manifest into every test executable too.
    // Both need Common Controls v6 and both run as the invoking user. The GUI
    // must not request elevation; privileged operations use system consent.
    let windows = tauri_build::WindowsAttributes::new_without_app_manifest();
    println!("cargo:rerun-if-changed=windows.manifest");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        for (name, level) in [("desktop", "asInvoker"), ("harness", "asInvoker")] {
            let xml = include_str!("windows.manifest").replace("requireAdministrator", level);
            let resource = dir.join(format!("{name}.rc"));
            let manifest_path = dir.join(format!("{name}.manifest"));
            std::fs::write(&manifest_path, xml).unwrap();
            std::fs::write(
                &resource,
                format!(
                    "1 24 \"{}\"\n",
                    manifest_path.display().to_string().replace('\\', "/")
                ),
            )
            .unwrap();
            if name == "desktop" {
                embed_resource::compile_for(&resource, ["smd-gui"], embed_resource::NONE)
            } else {
                embed_resource::compile_for_tests(&resource, embed_resource::NONE)
            }
            .manifest_required()
            .expect("embed Windows execution level");
        }
    }
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .windows_attributes(windows)
            .app_manifest(manifest),
    )
    .expect("build desktop resources and permissions");
}
