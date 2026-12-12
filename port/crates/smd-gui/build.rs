fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&["scan", "choose_folder"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("build desktop resources and permissions");
}
