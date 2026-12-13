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
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("build desktop resources and permissions");
}
