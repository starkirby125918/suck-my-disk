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
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("build desktop resources and permissions");
}
