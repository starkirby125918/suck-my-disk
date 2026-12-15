//! Build real temporary trees for metadata reads. Adjust index allocation
//! totals and timestamps to hit byte/day thresholds without giant fixtures.
use super::*;
use rusqlite::Connection;
use std::{fs, sync::atomic::AtomicBool};
use tempfile::TempDir;

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn file(&self, name: &str, bytes: &[u8]) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fn db(&self, name: &str, sql: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        Connection::open(path).unwrap().execute_batch(sql).unwrap();
    }
    fn scan(&self) -> Index {
        smd_platform::index(self.0.path(), 2, &AtomicBool::new(false)).unwrap()
    }
}
fn entry<'a>(index: &'a mut Index, relative: &str) -> &'a mut Node {
    let path = index.root.join(relative);
    index.entries.iter_mut().find(|n| n.path == path).unwrap()
}
fn pick<'a>(things: &'a [Thing], kind: &str) -> &'a Thing {
    things
        .iter()
        .find(|t| t.kind == kind)
        .unwrap_or_else(|| panic!("Missing kind {kind}"))
}
fn by_label<'a>(t: &'a Thing, label: &str) -> &'a Item {
    t.items
        .iter()
        .find(|r| r.label == label)
        .unwrap_or_else(|| panic!("Missing item {label}"))
}
fn project_fixture() -> Fixture {
    let f = Fixture::new();
    for path in [
        "proj/package.json",
        "proj/pnpm-lock.yaml",
        "proj/node_modules/x/a",
        "proj/src/main.js",
        "proj/py/pyproject.toml",
        "proj/py/uv.lock",
        "proj/py/.venv/pyvenv.cfg",
        "proj/py/.venv/bin/activate",
        "proj/py/.venv/lib/python3.12/site-packages/pkg/module.py",
        "proj/rs/Cargo.toml",
        "proj/rs/target/o",
        "proj/other/target/keep",
    ] {
        f.file(path, b"x");
    }
    f
}
fn project_scan(f: &Fixture) -> Index {
    let mut i = f.scan();
    for dir in [
        "proj/node_modules",
        "proj/py/.venv",
        "proj/rs/target",
        "proj/other/target",
    ] {
        entry(&mut i, dir).bytes = 30 * MB;
    }
    i
}
fn set_mtime(f: &Fixture, relative: &str, stamp: i64) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(f.path(relative))
        .unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(stamp as u64))
        .unwrap();
}
fn age(i: &mut Index, stamp: i64) {
    for n in &mut i.entries {
        n.modified = stamp;
    }
}
const NOW: i64 = 1_800_000_000;

#[test]
fn project_artifacts_and_restore_commands() {
    let f = project_fixture();
    let mut i = project_scan(&f);
    age(&mut i, NOW - 31 * DAY);
    let out = projects::recognize(&Context::new(&i, 30, false, false, NOW));
    let project = pick(&out, "project");
    assert_eq!(project.items.len(), 3);
    let commands = [
        ("node_modules", "pnpm install"),
        ("venv", "uv sync"),
        ("target", "cargo build"),
    ];
    for (kind, cmd) in commands {
        let row = by_label(project, kind);
        assert_eq!(row.restore.as_deref(), Some(cmd));
        assert!(row.preselected);
        assert!(matches!(row.action, Action::Delete { .. }));
    }
}

#[test]
fn exact_day_and_size_boundaries_and_activity_veto() {
    let f = Fixture::new();
    for p in ["a/package.json", "a/yarn.lock", "a/node_modules/data"] {
        f.file(p, b"test");
    }
    let mut i = f.scan();
    age(&mut i, NOW - 30 * DAY);
    let dir = "a/node_modules";
    entry(&mut i, dir).bytes = 20 * MB - 1;
    let projects = |i: &Index| projects::recognize(&Context::new(i, 30, false, false, NOW));
    assert!(projects(&i).is_empty());
    entry(&mut i, dir).bytes += 1;
    entry(&mut i, dir).modified = NOW - 7 * DAY;
    assert!(projects(&i)[0].items[0].preselected);
    entry(&mut i, dir).modified += 1;
    assert!(!projects(&i)[0].items[0].preselected);
    entry(&mut i, dir).modified -= 1;
    entry(&mut i, "a/package.json").modified += 1;
    assert!(!projects(&i)[0].items[0].preselected);
    age(&mut i, 0);
    assert!(!projects(&i)[0].items[0].preselected);
    age(&mut i, NOW - 60 * DAY);
    entry(&mut i, dir).incomplete = true;
    assert!(matches!(projects(&i)[0].items[0].action, Action::None));
}

#[test]
fn unlocked_projects_and_vendored_manifests_are_never_defaults() {
    let f = Fixture::new();
    for p in [
        "a/package.json",
        "a/node_modules/x/package.json",
        "a/node_modules/x/node_modules/blob",
    ] {
        f.file(p, b"-");
    }
    let mut i = f.scan();
    entry(&mut i, "a/node_modules").bytes = 30 * MB;
    entry(&mut i, "a/node_modules/x/node_modules").bytes = 30 * MB;
    age(&mut i, NOW - 60 * DAY);
    let out = projects::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].items.len(), 1);
    assert!(!out[0].items[0].preselected);
    assert!(!out[0].items[0].warnings.is_empty());
}

#[test]
fn nested_project_stack_keeps_sibling_activity_and_protected_paths_separate() {
    let f = Fixture::new();
    for base in ["a", "a/nested", "aa", "a/private/repo"] {
        for part in ["package.json", "yarn.lock", "node_modules/lib/source"] {
            f.file(&format!("{base}/{part}"), b"x");
        }
    }
    f.file("a/nested/.git/HEAD", b"invalid");
    f.file("a/nested/src/fresh", b"x");
    f.file("a/z-source", b"x");
    let mut i = f.scan();
    age(&mut i, NOW - 90 * DAY);
    for n in &mut i.entries {
        // Walkers may already have filtered cloud paths. Exercise the
        // recognizer independently by inserting one in the synthetic index.
        if let Ok(suffix) = n.path.strip_prefix(f.path("a/private")) {
            n.path = f.path("a/OneDrive - Team").join(suffix);
        }
        if name(&n.path) == "node_modules" {
            n.bytes = 30 * MB;
        }
    }
    i.entries.sort_by(|a, b| a.path.cmp(&b.path));
    entry(&mut i, "a/nested/src/fresh").modified = NOW;
    entry(&mut i, "a/OneDrive - Team/repo/package.json").modified = NOW;
    let results = |i: &Index| projects::recognize(&Context::new(i, 30, false, false, NOW));
    let out = results(&i);
    assert_eq!(out.len(), 3);
    assert!(out.iter().all(|t| t.items.len() == 1));
    for t in out {
        if t.title == "nested" {
            assert_eq!(t.last_active, Some(iso_time(NOW)));
            assert!(matches!(t.items[0].action, Action::None));
        } else {
            assert!(matches!(t.title.as_str(), "a" | "aa"));
            assert!(t.items[0].preselected);
        }
    }
    entry(&mut i, "a/z-source").modified = NOW;
    let out = results(&i);
    assert_eq!(out.iter().filter(|p| p.items[0].preselected).count(), 1);
    assert_eq!(
        out.iter().find(|p| p.items[0].preselected).unwrap().title,
        "aa"
    );
}

#[test]
fn rejected_generic_build_replays_activity_and_nested_project_discovery() {
    let f = Fixture::new();
    for path in [
        "repo/.git/HEAD",
        "repo/package.json",
        "repo/node_modules/lib/source",
        "repo/build/fresh",
        "repo/build/sub/.git/HEAD",
        "repo/build/sub/package.json",
        "repo/build/sub/node_modules/lib/source",
    ] {
        f.file(path, b"invalid");
    }
    let mut i = f.scan();
    age(&mut i, NOW - 90 * DAY);
    entry(&mut i, "repo/build/fresh").modified = NOW;
    for path in [
        "repo/build",
        "repo/node_modules",
        "repo/build/sub/node_modules",
    ] {
        entry(&mut i, path).bytes = 30 * MB;
    }
    let out = projects::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(out.len(), 2);
    for t in out {
        assert_eq!(t.items.len(), 1);
        assert_eq!(t.items[0].label, "node_modules");
        assert!(matches!(t.items[0].action, Action::None));
        assert_eq!(t.last_active == Some(iso_time(NOW)), t.title == "repo");
    }
}

#[test]
fn external_disk_projects_and_hidden_tools() {
    let f = Fixture::new();
    for base in [
        "work/demo",
        ".vscode-server/ext",
        "Offload/bun/install/global",
    ] {
        for p in ["package.json", "bun.lock", "node_modules/content"] {
            f.file(&format!("{base}/{p}"), b"test");
        }
    }
    f.file("package.json", b"{}");
    f.file("installer.iso", b"x");
    let mut index = f.scan();
    for n in &mut index.entries {
        n.bytes = 100 * MB;
    }
    let result = recognize(&index, 30, false, true);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].kind, "project");
    assert_eq!(
        result[0].path.as_deref().map(Path::new),
        Some(f.path("work/demo").as_path())
    );
    assert!(!result[0].items[0].preselected);
    age(
        &mut index,
        time::OffsetDateTime::now_utc().unix_timestamp() - 120 * DAY,
    );
    let dormant = recognize(&index, 30, false, true);
    assert_eq!(dormant.len(), 1);
    assert_eq!(dormant[0].path, result[0].path);
    assert!(dormant[0].items[0].preselected);
    assert_eq!(dormant[0].items[0].restore.as_deref(), Some("bun install"));
    entry(&mut index, "work/demo/node_modules").incomplete = true;
    let partial = recognize(&index, 30, false, true);
    assert!(
        partial
            .iter()
            .flat_map(|t| &t.items)
            .all(|i| !i.preselected)
    );
}

#[test]
fn uv_combo_and_bun_targets_preserve_their_coverage_and_identity() {
    let f = project_fixture();
    f.file(".cache/uv/simple-v2/blob", b"data");
    f.file(".bun/install/cache/archive", b"data");
    fs::hard_link(f.path(".bun/install/cache/archive"), f.path("linked")).unwrap();
    let mut index = project_scan(&f);
    age(&mut index, NOW - 70 * DAY);
    entry(&mut index, ".cache/uv").bytes = 260 * MB;
    let cache = entry(&mut index, ".bun/install/cache");
    cache.bytes = 50 * MB;
    cache.modified = NOW;
    let expected_id = format!("{:032x}", cache.id);
    let ctx = Context::new(&index, 30, false, false, NOW);
    let out = caches::recognize(&ctx, &projects::recognize(&ctx));
    let bun = &out.iter().find(|t| t.id == "cache:bun").unwrap().items[0];
    assert!(!bun.preselected);
    assert!(bun.estimate_is_lower_bound);
    assert!(bun.warnings.len() >= 2);
    assert_eq!(
        bun.target.as_ref().unwrap()["bunCache"]["folder"]["id"],
        expected_id
    );
    assert!(matches!(&bun.action,Action::Command{argv,..} if argv==&["bun","pm","cache","rm"]));
    let uv = out.iter().find(|t| t.id == "cache:uv").unwrap();
    let combo = uv.items.iter().find(|i| i.id == "uv:combo").unwrap();
    assert!(combo.covers.contains(&"uv:prune".into()));
    assert!(combo.covers.contains(&"uv:clean".into()));
    assert!(combo.covers.iter().any(|s| s.starts_with("art:")));
    assert!(matches!(&combo.action,Action::Compound{actions} if actions.len()==2));
    assert!(!combo.preselected);
}

#[test]
fn bun_cache_is_a_directory_and_never_infers_a_target_from_a_file_or_partial_scan() {
    let f = Fixture::new();
    f.file(".bun/install/cache", b"x");
    let mut index = f.scan();
    let n = entry(&mut index, ".bun/install/cache");
    n.bytes = 55 * MB;
    assert!(caches::recognize(&Context::new(&index, 30, false, false, NOW), &[]).is_empty());
    let n = entry(&mut index, ".bun/install/cache");
    n.is_dir = true;
    n.incomplete = true;
    let out = caches::recognize(&Context::new(&index, 30, false, false, NOW), &[]);
    assert!(out[0].items[0].target.is_none());
    assert!(!out[0].items[0].preselected);
}

#[test]
fn npx_groups_versions_but_skips_fresh_installations() {
    let f = Fixture::new();
    for (folder, version) in [("aaa", "1.1.0"), ("bbb", "1.2.0"), ("ccc", "1.3.0")] {
        let root = format!(".npm/_npx/{folder}");
        f.file(
            &format!("{root}/package.json"),
            br#"{"dependencies":{"hello":"*"}}"#,
        );
        f.file(
            &format!("{root}/node_modules/hello/package.json"),
            format!(r#"{{"version":"{version}"}}"#).as_bytes(),
        );
    }
    let mut index = f.scan();
    entry(&mut index, ".npm/_npx").bytes = 100 * MB;
    entry(&mut index, ".npm/_npx/ccc").modified = NOW;
    let out = caches::recognize(
        &Context::new(&index, 30, false, false, NOW + 100 * DAY),
        &[],
    );
    assert!(out[0].items[0].reason.contains("1.3.0"));
    entry(&mut index, ".npm/_npx/aaa").modified = NOW - 10 * DAY;
    entry(&mut index, ".npm/_npx/bbb").modified = NOW - 10 * DAY;
    let out = caches::recognize(&Context::new(&index, 30, false, false, NOW), &[]);
    let row = &out[0].items[0];
    assert!(
        row.reason.contains("1.1.0")
            && row.reason.contains("1.2.0")
            && !row.reason.contains("1.3.0")
    );
    assert!(matches!(&row.action,Action::DeleteAll{paths} if paths.len()==2));
}

#[test]
fn only_uncovered_large_files_and_grouped_model_shards() {
    let f = Fixture::new();
    for p in [
        "Downloads/Setup.msi",
        "Movies/video.mp4",
        "vault/secrets.c9r",
        ".hidden/file",
        "proj/node_modules/lib/a",
        "model/config.json",
        "model/a.safetensors",
        "model/b.safetensors",
        "busy/x",
    ] {
        f.file(p, b"fixture");
    }
    let mut index = f.scan();
    for n in &mut index.entries {
        n.bytes = if n.is_dir { 250 * MB } else { 100 * MB };
    }
    let covered = Thing {
        items: vec![Item {
            path: f.path("busy").to_str().map(str::to_owned),
            ..Item::default()
        }],
        ..Thing::default()
    };
    let result = large::recognize(&Context::new(&index, 30, false, false, NOW), &[covered]);
    let ids = result.iter().map(|t| t.id.as_str()).collect::<HashSet<_>>();
    assert_eq!(
        ids,
        HashSet::from(["large:installer", "large:video", "large:model"])
    );
    for t in result {
        assert_eq!(t.items.len(), 1);
        assert!(!t.items[0].preselected);
        if t.id == "large:model" {
            assert_eq!(t.items[0].path.as_deref(), f.path("model").to_str());
            assert!(matches!(t.items[0].action, Action::None));
        } else {
            assert!(matches!(t.items[0].action, Action::Trash { .. }));
        }
    }
}

#[test]
fn app_discovery_never_launches_desktop_entries_or_counts_hidden_apps() {
    let f = Fixture::new();
    f.file(
        ".local/share/applications/editor.desktop",
        "[Desktop Entry]\nType=Application\nName=Editor\nName[zh_CN]=编辑器\nExec=ignored\n"
            .as_bytes(),
    );
    f.file(
        ".local/share/applications/hidden.desktop",
        b"[Desktop Entry]\nType=Application\nHidden=true\nName=Hidden\n",
    );
    f.file("AppData/Local/Programs/Foo/Foo.exe", b"dummy");
    f.file("Apps/Tool.AppImage", b"dummy");
    let i = f.scan();
    let en = catalog::apps(&Context::new(&i, 30, false, false, NOW));
    let zh = catalog::apps(&Context::new(&i, 30, true, false, NOW));
    assert_eq!(en.len(), 3);
    for (a, b) in en.iter().zip(&zh) {
        assert_eq!(a.id, b.id);
        if a.title == "Editor" {
            assert_eq!(b.title, "编辑器");
        }
        if a.title == "Tool.AppImage" {
            assert!(matches!(a.items[0].action, Action::Trash { .. }));
        } else {
            assert!(matches!(a.items[0].action, Action::None));
        }
    }
}

#[test]
fn chromium_profiles_stay_separate_and_no_database_is_modified() {
    let f = Fixture::new();
    let db = ".config/google-chrome/Default/History";
    f.db(db, crate::browser_db::samples::CHROME_SCHEMA);
    f.db(
        ".config/google-chrome/Profile 1/Network/Cookies",
        crate::browser_db::samples::COOKIES,
    );
    f.db(
        ".config/google-chrome/Default/Web Data",
        crate::browser_db::samples::FORMS,
    );
    f.file(".config/google-chrome/Default/Login Data", b"private");
    f.file(".config/google-chrome/Default/Sessions/Last", b"session");
    let before = fs::read(f.path(db)).unwrap();
    let i = f.scan();
    let out = browser::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(out.len(), 2);
    let default = out.iter().find(|t| t.title.ends_with("Default")).unwrap();
    assert_eq!(default.items.len(), 4);
    assert_eq!(by_label(default, "Browsing history").records, Some(2));
    assert_eq!(by_label(default, "Download list").records, Some(1));
    assert_eq!(by_label(default, "Form entries").records, Some(1));
    assert!(
        out.iter()
            .flat_map(|t| &t.items)
            .all(|i| !i.preselected && matches!(i.tier, Tier::Erase))
    );
    assert_eq!(fs::read(f.path(db)).unwrap(), before);
    assert_eq!(
        fs::read(f.path(".config/google-chrome/Default/Login Data")).unwrap(),
        b"private"
    );
    assert!(!f.path(&format!("{db}-journal")).exists());
}

#[test]
fn firefox_history_template_preserves_bookmarks_and_avoids_dynamic_sql() {
    let f = Fixture::new();
    let db = ".mozilla/firefox/profile.default/places.sqlite";
    f.db(
        db,
        &format!(
            "{} INSERT INTO moz_places VALUES (1,'example',2,3,1);
        INSERT INTO moz_historyvisits VALUES(1,1,3);
        INSERT INTO moz_bookmarks VALUES(1,1,'retained');",
            crate::browser_db::samples::PLACES
        ),
    );
    let i = f.scan();
    let out = browser::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(out[0].items[0].records, Some(1));
    assert!(
        browser_sql("gecko_history").unwrap().iter().all(|s| !s
            .contains("DELETE FROM moz_bookmarks")
            && !s.contains("UPDATE moz_bookmarks"))
    );
    assert!(browser_sql("unknown").is_none());
}

#[test]
fn browser_unsafe_schema_or_stale_identity_changes_the_item_to_guidance() {
    let f = Fixture::new();
    let file = ".config/chromium/Default/Cookies";
    f.db(file,"CREATE TABLE cookies(id INTEGER); INSERT INTO cookies VALUES(1); CREATE TRIGGER unexpected AFTER DELETE ON cookies BEGIN INSERT INTO cookies VALUES (2); END;");
    let i = f.scan();
    let results = || browser::recognize(&Context::new(&i, 30, false, false, NOW));
    assert!(matches!(results()[0].items[0].action, Action::None));
    f.file(file, b"replacement contents");
    assert!(matches!(results()[0].items[0].action, Action::None));
}

#[test]
fn coverage_reports_avoid_inferring_unseen_space_is_system_owned() {
    let f = Fixture::new();
    let mut i = f.scan();
    i.summary.errors = 4;
    i.summary.skipped = 3;
    i.volume_total = 1024;
    i.volume_free = 700;
    let sys = catalog::system(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(sys[0].bytes, 0);
    assert_eq!(sys[1].bytes, 324);
    assert!(sys.iter().all(|s| s.items.is_empty()));
}

#[test]
fn shared_ollama_blobs_count_once_and_catalogs_keep_model_stores_separate() {
    let f = Fixture::new();
    let digest = "f".repeat(64);
    let blob = format!(".ollama/models/blobs/sha256-{digest}");
    f.file(&blob, b"model bytes");
    for tag in ["first", "second"] {
        let manifest = serde_json::json!({"layers":[{"digest":format!("sha256:{digest}"),"size":2000},{"digest":"../../unexpected","size":1000}]});
        f.file(
            &format!(".ollama/models/manifests/registry/library/sample/{tag}"),
            manifest.to_string().as_bytes(),
        );
    }
    f.file(
        ".cache/huggingface/hub/models--Org--Tiny/config.json",
        b"{}",
    );
    f.file(".lmstudio/models/Org/Tiny/model.gguf", b"model");
    f.file(".cache/modelscope/hub/Org/Test/model", b"model");
    let mut index = f.scan();
    entry(&mut index, &blob).bytes = 9000;
    for n in &mut index.entries {
        if n.is_dir {
            n.bytes = 100 * MB;
        }
    }
    let things = catalog::models(&Context::new(&index, 30, false, false, NOW));
    assert_eq!(things.len(), 4);
    let ollama = things.iter().find(|t| t.title == "Ollama").unwrap();
    assert_eq!(ollama.items.len(), 2);
    assert_eq!(ollama.items.iter().map(|i| i.bytes).sum::<u64>(), 9000);
    assert!(things.iter().flat_map(|t| &t.items).all(|i| !i.preselected));
    assert!(
        ollama
            .items
            .iter()
            .all(|i| matches!(i.action, Action::None))
    );
    for tag in ["first", "second"] {
        let label = format!("sample:{tag}");
        let row = ollama.items.iter().find(|i| i.label == label).unwrap();
        let pull = format!("ollama pull {label}");
        assert_eq!(row.restore.as_deref(), Some(pull.as_str()));
        assert!(row.reason.contains(&format!("ollama rm {label}")));
        assert!(row.reason.contains(&pull));
        assert!(!row.preselected);
    }
    for (prefix, relative, tier) in [
        (
            "hf:",
            ".cache/huggingface/hub/models--Org--Tiny",
            Tier::Regenerable,
        ),
        (
            "modelscope:",
            ".cache/modelscope/hub/Org/Test",
            Tier::Regenerable,
        ),
        ("lms:", ".lmstudio/models/Org/Tiny", Tier::Yours),
    ] {
        let row = things
            .iter()
            .flat_map(|t| &t.items)
            .find(|i| i.id.starts_with(prefix))
            .unwrap();
        assert_eq!(row.tier, tier, "{prefix}");
        match &row.action {
            Action::Trash { path } => {
                assert_eq!(PathBuf::from(path), f.path(relative), "{prefix}")
            }
            other => panic!("{prefix} must be a manual Trash choice, got {other:?}"),
        }
    }
}

#[test]
fn projects_with_source_media_are_not_treated_as_disposable() {
    let f = project_fixture();
    f.file("proj/rs/target/user/final.mov", b"keep");
    let mut i = project_scan(&f);
    age(&mut i, NOW - 60 * DAY);
    let result = projects::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(result[0].items.len(), 2);
    assert!(result[0].items.iter().all(|i| i.label != "target"));
    assert_eq!(
        fs::read(f.path("proj/rs/target/user/final.mov")).unwrap(),
        b"keep"
    );
}

#[test]
fn desktop_names_and_json_are_language_independent_identifiers() {
    let f = Fixture::new();
    f.file("Downloads/Player-1.0-setup.msi", b"msi");
    f.file("AppData/Local/Programs/Player/player.exe", b"app");
    f.file(".config/Example/file", b"data");
    let mut i = f.scan();
    entry(&mut i, "Downloads/Player-1.0-setup.msi").bytes = 20 * MB;
    entry(&mut i, ".config/Example").bytes = 1_000 * MB;
    let en = recognize(&i, 30, false, false);
    let zh = recognize(&i, 30, true, false);
    let ids = |things: Vec<Thing>| {
        things
            .iter()
            .flat_map(|t| t.items.iter().map(|i| i.id.clone()))
            .collect::<Vec<_>>()
    };
    let data = pick(&en, "appData");
    assert!(matches!(data.items[0].action, Action::None));
    let installer = pick(&en, "largeFile");
    assert!(installer.items[0].reason.contains("Player"));
    assert_eq!(ids(en), ids(zh));
}

#[cfg(unix)]
#[test]
fn distinct_non_utf8_names_never_share_an_item_id_or_execution_target() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = Fixture::new();
    for raw in [b"file-\xfe", b"file-\xff"] {
        fs::write(f.0.path().join(OsStr::from_bytes(raw)), b"data").unwrap();
    }
    let mut i = f.scan();
    for n in &mut i.entries {
        n.bytes = 100 * MB;
    }
    let output = recognize(&i, 30, false, false);
    let items = &pick(&output, "largeFile").items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].label, items[1].label);
    assert_ne!(items[0].id, items[1].id);
    assert!(
        items
            .iter()
            .all(|i| i.path.is_none() && matches!(i.action, Action::None))
    );
}

#[test]
fn bun_deep_changes_and_missing_times_never_enter_the_default_selection() {
    let f = Fixture::new();
    f.file(".bun/install/cache/pkg/data", b"x");
    let mut index = f.scan();
    let root = ".bun/install/cache";
    entry(&mut index, root).bytes = 50 * MB;
    // The scanner has already propagated the newest descendant to its folder.
    for stamp in [0, NOW, NOW - 7 * DAY + 1, NOW - 31 * DAY] {
        entry(&mut index, root).modified = stamp;
        entry(&mut index, ".bun/install/cache/pkg/data").modified = stamp;
        let rows = caches::recognize(&Context::new(&index, 30, false, false, NOW), &[]);
        let row = &rows[0].items[0];
        assert!(!row.preselected);
        assert_eq!(row.warnings.is_empty(), stamp == NOW - 31 * DAY);
    }
}

#[test]
fn missing_verified_bun_adapter_is_guidance_only_even_for_old_caches() {
    let f = Fixture::new();
    f.file(".bun/install/cache/pkg/data", b"x");
    let mut index = f.scan();
    entry(&mut index, ".bun/install/cache").bytes = 50 * MB;
    age(&mut index, 1);
    let report = recognize(&index, 30, false, false);
    let bun = &pick(&report, "devCache").items[0];
    assert_eq!(bun.tier, Tier::Guide);
    assert_eq!(bun.action, Action::None);
    assert!(!bun.preselected);
    assert!(bun.target.is_none());
    assert_eq!(
        fs::read(f.path(".bun/install/cache/pkg/data")).unwrap(),
        b"x"
    );
}

#[test]
fn off_limits_cache_and_profile_paths_are_never_proposed() {
    let f = Fixture::new();
    f.file(".ssh/.bun/install/cache/x", b"x");
    f.file(".gnupg/.config/chromium/Default/History", b"x");
    f.file("OneDrive/demo/package.json", b"{}");
    f.file("OneDrive/demo/node_modules/package/demo", b"sample");
    let i = f.scan();
    assert_eq!(i.summary.skipped, 3);
    assert!(
        recognize(&i, 30, false, false)
            .iter()
            .all(|t| t.kind == "system")
    );
}

#[test]
fn installer_matches_complete_names_and_stops_at_version_tags() {
    let f = Fixture::new();
    let files = [
        "Player-1.0.msi",
        "P.layer-v2.12.msi",
        "Players-Pack.msi",
        "Unknown.msi",
    ];
    for file in files {
        f.file(file, b"fixture");
    }
    let mut i = f.scan();
    for n in &mut i.entries {
        n.bytes = 20 * MB;
    }
    let apps = vec![Thing {
        kind: "app".into(),
        title: "Player".into(),
        ..Thing::default()
    }];
    let out = large::recognize(&Context::new(&i, 30, false, false, NOW), &apps);
    for (idx, label) in files.iter().enumerate() {
        assert_eq!(by_label(&out[0], label).reason.contains("Player"), idx < 2);
    }
}

#[test]
fn report_language_and_legacy_optional_fields_round_trip() {
    let mut report = Report {
        created_at: iso_time(NOW),
        volume_total: 1,
        volume_free: 1,
        scanned: 0,
        things: Vec::new(),
        language: Some("zh".to_owned()),
    };
    let value = serde_json::to_value(&report).unwrap();
    report = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(report.language.as_deref(), Some("zh"));
    let mut old = value;
    old.as_object_mut().unwrap().remove("language");
    assert_eq!(
        serde_json::from_value::<Report>(old).unwrap().language,
        None
    );
}

#[test]
fn erase_tier_record_count_and_nested_actions_survive_json_round_trip() {
    let row = Item {
        tier: Tier::Erase,
        records: Some(5),
        action: Action::Erase {
            db: "synthetic".into(),
            sql: browser_sql("gecko_cookies").unwrap(),
        },
        ..Item::default()
    };
    let mut value = serde_json::to_value(&row).unwrap();
    assert_eq!(value["tier"], 4);
    assert_eq!(value["action"]["erase"]["db"], "synthetic");
    assert_eq!(serde_json::from_value::<Item>(value.clone()).unwrap(), row);
    value.as_object_mut().unwrap().remove("records");
    assert_eq!(serde_json::from_value::<Item>(value).unwrap().records, None);
    assert!(serde_json::from_str::<Tier>("5").is_err());
}

#[test]
fn nontrivial_activity_veto_is_project_specific_and_content_free() {
    let f = project_fixture();
    let code = f.path("proj");
    let encoded = code
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let agent = format!(".claude/projects/{encoded}");
    f.file(
        &format!("{agent}/session.jsonl"),
        b"no content inspection required",
    );
    let mut i = project_scan(&f);
    age(&mut i, NOW - 60 * DAY);
    entry(&mut i, &agent).modified = NOW;
    let result = projects::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(result[0].activity_source.as_deref(), Some("Claude Code"));
    assert!(result[0].items.iter().all(|row| !row.preselected));
}

#[test]
fn explicit_project_root_keeps_dot_artifacts_and_never_becomes_a_cleaning_target() {
    let f = Fixture::new();
    f.file("pyproject.toml", b"[project]");
    f.file("uv.lock", b"lock");
    f.file(".venv/pyvenv.cfg", b"fixture");
    f.file(".venv/Scripts/activate.bat", b"fixture");
    f.file(".venv/Lib/site-packages/pkg/module.py", b"fixture");
    let mut i = f.scan();
    entry(&mut i, ".venv").bytes = 20 * MB;
    age(&mut i, NOW - 31 * DAY);
    let out = projects::recognize(&Context::new(&i, 30, false, false, NOW));
    assert_eq!(out[0].path.as_deref(), i.root.to_str());
    let row = by_label(&out[0], "venv");
    assert_ne!(row.path, out[0].path);
    assert_eq!(row.restore.as_deref(), Some("uv sync"));
}

#[test]
fn regular_files_under_the_same_cache_name_never_produce_cleanup_actions() {
    let f = Fixture::new();
    f.file(".bun/install/cache", b"not a directory");
    let mut i = f.scan();
    entry(&mut i, ".bun/install/cache").bytes = 100 * MB;
    for t in recognize(&i, 30, false, false) {
        assert!(t.items.is_empty());
    }
}

#[test]
fn a_venv_marker_must_not_make_nested_source_disposable() {
    for (dir, extra) in [
        ("product", "src/main.py"),
        (".venv", "main.py"),
        ("venv", "pyproject.toml"),
        (".venv", "work/Cargo.toml"),
        ("venv", "lib/repo/.git/HEAD"),
    ] {
        let f = Fixture::new();
        f.file("proj/pyproject.toml", b"[project]");
        f.file("proj/uv.lock", b"test");
        for file in [
            "pyvenv.cfg",
            "bin/activate",
            "lib/python3/site-packages/pkg/module.py",
            extra,
        ] {
            f.file(&format!("proj/{dir}/{file}"), b"keep");
        }
        let mut index = f.scan();
        entry(&mut index, &format!("proj/{dir}")).bytes = 42 * MB;
        age(&mut index, NOW - 31 * DAY);
        let projects = projects::recognize(&Context::new(&index, 30, false, false, NOW));
        assert!(
            projects
                .iter()
                .flat_map(|p| &p.items)
                .all(|i| i.tier == Tier::Guide),
            "{dir} {extra}"
        );
    }
}

#[test]
fn a_media_guide_vetoes_an_ancestor_even_in_a_combined_action() {
    let mut things = vec![
        Thing {
            kind: "media".into(),
            items: vec![Item {
                path: Some("project/target/frames".into()),
                ..Default::default()
            }],
            ..Default::default()
        },
        Thing {
            kind: "project".into(),
            items: vec![Item {
                tier: Tier::Regenerable,
                preselected: true,
                action: Action::Compound {
                    actions: vec![Action::DeleteAll {
                        paths: vec!["project/target".into()],
                    }],
                },
                ..Default::default()
            }],
            ..Default::default()
        },
    ];
    protect_media(&mut things, false);
    let row = &things[1].items[0];
    assert_eq!(row.tier, Tier::Guide);
    assert_eq!(row.action, Action::None);
    assert!(!row.preselected);
}

#[test]
fn shared_system_locations_and_library_roots_do_not_offer_file_actions() {
    let f = Fixture::new();
    for p in [
        "Program Files/Example/large.bin",
        "ProgramData/large.bin",
        "Windows/large.bin",
        "User/Photos.photoslibrary/data.bin",
        "Library/large.bin",
    ] {
        f.file(p, b"example");
    }
    let mut i = f.scan();
    for n in &mut i.entries {
        n.bytes = 120 * MB;
    }
    assert!(
        recognize(&i, 30, false, false)
            .iter()
            .all(|t| t.items.is_empty())
    );
}

#[test]
fn application_cache_only_actions_have_precise_owners_and_leave_user_data_out() {
    let f = Fixture::new();
    f.file("Demo.AppImage", b"binary");
    f.file(
        ".local/share/applications/org.example.Painter.desktop",
        b"[Desktop Entry]\nType=Application\nName=Painter\nExec=painter %U\n",
    );
    f.file(
        "AppData/Local/Programs/Microsoft VS Code/Code.exe",
        b"binary",
    );
    for p in [
        "Demo.AppImage.config/Demo",
        ".cache/org.example.Painter",
        "AppData/Roaming/Code",
    ] {
        f.file(&format!("{p}/Preferences"), b"keep");
        f.file(&format!("{p}/GPUCache/index"), b"index");
        f.file(&format!("{p}/GPUCache/data_0"), b"data");
        f.file(&format!("{p}/Cache/Cache_Data/index"), b"index");
        f.file(&format!("{p}/Cache/Cache_Data/0123456789abcdef_0"), b"data");
    }
    let index = f.scan();
    let result = catalog::apps(&Context::new(&index, 30, false, false, NOW));
    assert_eq!(result.len(), 3);
    for (app, program, profile) in [
        ("Demo.AppImage", "demo", "Demo.AppImage.config/Demo"),
        ("Painter", "painter", ".cache/org.example.Painter"),
        ("Microsoft VS Code", "code", "AppData/Roaming/Code"),
    ] {
        let group = result.iter().find(|t| t.title == app).unwrap();
        let row = group
            .items
            .iter()
            .find(|i| i.tier == Tier::Regenerable)
            .unwrap();
        assert!(!row.preselected);
        assert_eq!(row.app.as_deref(), Some(program));
        let Action::DeleteAll { paths } = &row.action else {
            panic!("expected cache list")
        };
        assert_eq!(
            paths.iter().map(PathBuf::from).collect::<HashSet<_>>(),
            HashSet::from([
                f.path(profile).join("GPUCache"),
                f.path(profile).join("Cache")
            ])
        );
        assert_eq!(
            fs::read(f.path(profile).join("Preferences")).unwrap(),
            b"keep"
        );
        let uninstall = group
            .items
            .iter()
            .find(|i| i.id.starts_with("apps:uninstall:"))
            .unwrap();
        if app == "Demo.AppImage" {
            assert!(matches!(uninstall.action, Action::Trash { .. }));
        } else {
            assert_eq!(uninstall.action, Action::None);
        }
    }
}

#[test]
fn duplicate_programs_generic_names_and_suspicious_caches_have_no_owner() {
    let f = Fixture::new();
    for name in ["a/Demo", "b/Demo", "App", "Local", "Linked", "NoIndex"] {
        f.file(&format!("{name}.AppImage"), b"binary");
        let profile = format!(
            "{name}.AppImage.config/{}",
            name.rsplit('/').next().unwrap()
        );
        if name != "NoIndex" {
            f.file(&format!("{profile}/GPUCache/index"), b"marker");
        }
        f.file(&format!("{profile}/GPUCache/data_0"), b"blob");
        if name == "Local" {
            f.file(&format!("{profile}/GPUCache/personal.txt"), b"keep");
        }
        if name == "Linked" {
            fs::hard_link(
                f.path(&format!("{profile}/GPUCache/data_0")),
                f.path("linked"),
            )
            .unwrap();
        }
    }
    f.file("AppData/Local/Programs/Other/unrelated.exe", b"test");
    f.file("AppData/Roaming/Other/Preferences", b"test");
    f.file("AppData/Roaming/Other/GPUCache/index", b"test");
    f.file(
        ".local/share/applications/org.example.Layout.desktop",
        b"[Desktop Entry]\nType=Application\nName=Layout\nExec=other-program\n",
    );
    f.file(".cache/org.example.Layout/GPUCache/index", b"test");
    let index = f.scan();
    let result = catalog::apps(&Context::new(&index, 30, false, false, NOW));
    assert_eq!(result.len(), 8);
    assert!(
        result
            .iter()
            .flat_map(|t| &t.items)
            .all(|row| row.tier != Tier::Regenerable)
    );
}

#[test]
fn disappearing_portable_app_leaves_its_private_cache_untouched() {
    let f = Fixture::new();
    f.file("Demo.AppImage", b"application");
    f.file("Demo.AppImage.config/Demo/GPUCache/index", b"cached");
    let before = f.scan();
    assert_eq!(
        catalog::apps(&Context::new(&before, 30, false, false, NOW))[0]
            .items
            .len(),
        2
    );
    fs::rename(f.path("Demo.AppImage"), f.path("Demo.moved")).unwrap();
    let after = f.scan();
    assert!(catalog::apps(&Context::new(&after, 30, false, false, NOW)).is_empty());
    assert_eq!(
        fs::read(f.path("Demo.AppImage.config/Demo/GPUCache/index")).unwrap(),
        b"cached"
    );
}

fn sample_gguf(split: bool) -> Vec<u8> {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(10u64.to_le_bytes());
    bytes.extend(if split { 2u64 } else { 1u64 }.to_le_bytes());
    let put = |bytes: &mut Vec<u8>, s: &str| {
        bytes.extend((s.len() as u64).to_le_bytes());
        bytes.extend(s.as_bytes());
    };
    put(&mut bytes, "general.architecture");
    bytes.extend(8u32.to_le_bytes());
    put(&mut bytes, "llama");
    if split {
        put(&mut bytes, "split.count");
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
    }
    bytes.extend([0; 64]);
    bytes
}

#[test]
fn model_stores_offer_only_manual_recycle_and_keep_other_weights_as_guidance() {
    let f = Fixture::new();
    let store = ".lmstudio/models/Owner/Standalone/model.gguf";
    f.file(store, &sample_gguf(false));
    f.file("loose/single.gguf", &sample_gguf(false));
    f.file("split/first-00001-of-00002.gguf", &sample_gguf(false));
    f.file("renamed/shard.gguf", &sample_gguf(true));
    f.file("mixed/model.gguf", &sample_gguf(false));
    f.file("mixed/notes.txt", b"keep");
    f.file("bad/unknown.gguf", b"data");
    f.file("linked/model.gguf", &sample_gguf(false));
    fs::hard_link(f.path("linked/model.gguf"), f.path("alias")).unwrap();
    f.file(
        ".cache/huggingface/hub/models--Owner--Repo/model.gguf",
        &sample_gguf(false),
    );
    // A lookalike nested below another directory is not one of the fixed default stores.
    f.file(
        "vendor/.cache/huggingface/hub/models--Owner--Nested/weights.bin",
        b"not a recognized default store",
    );
    let mut i = f.scan();
    for n in &mut i.entries {
        if n.is_dir || ext(&n.path) == "gguf" {
            n.bytes = 120 * MB;
        }
    }
    let things = recognize(&i, 30, false, false);
    let lms_dir = f.path(".lmstudio/models/Owner/Standalone");
    let hf_dir = f.path(".cache/huggingface/hub/models--Owner--Repo");
    let mut allowed = HashSet::new();
    let mut guides = 0;
    for row in things
        .iter()
        .filter(|t| t.kind == "model" || t.kind == "largeFile")
        .flat_map(|t| &t.items)
    {
        assert!(!row.preselected);
        match &row.action {
            Action::Trash { path } => {
                let target = PathBuf::from(path);
                assert_ne!(target, f.path(store), "the model file is not the target");
                allowed.insert(target);
            }
            Action::None => guides += 1,
            _ => panic!("Unexpected model action"),
        }
    }
    assert_eq!(
        allowed,
        HashSet::from([lms_dir.clone(), hf_dir.clone(), f.path("loose/single.gguf")])
    );
    for row in things
        .iter()
        .filter(|t| t.kind == "model")
        .flat_map(|t| &t.items)
    {
        if let Action::Trash { path } = &row.action {
            if Path::new(path) == hf_dir.as_path() {
                assert_eq!(row.tier, Tier::Regenerable);
            } else {
                assert_eq!(row.tier, Tier::Yours);
            }
        }
    }
    assert!(
        things.iter().all(|t| {
            t.kind != "model"
                || t.path
                    .as_deref()
                    .is_none_or(|p| !p.contains("models--Owner--Nested"))
        }),
        "lookalike store must not become a model action"
    );
    assert!(guides >= 4);
    assert_eq!(fs::read(f.path("mixed/notes.txt")).unwrap(), b"keep");
}

#[test]
fn codex_session_cwd_vetoes_preselection_without_reading_prompts() {
    let f = project_fixture();
    let project = f.path("proj");
    let relative = ".codex/sessions/2026/12/15/rollout.jsonl";
    let session = serde_json::to_vec(&serde_json::json!({
        "type": "session",
        "payload": {"cwd": project.to_string_lossy(), "prompt": "never copied"}
    }))
    .unwrap();
    f.file(relative, &session);
    set_mtime(&f, relative, NOW);
    let mut index = project_scan(&f);
    age(&mut index, NOW - 60 * DAY);
    entry(&mut index, relative).modified = NOW;
    let out = projects::recognize(&Context::new(&index, 30, false, false, NOW));
    let row = out
        .iter()
        .find(|t| t.path.as_deref() == project.to_str())
        .unwrap();
    assert_eq!(row.activity_source.as_deref(), Some("Codex"));
    assert!(row.items.iter().all(|item| !item.preselected));
}

#[test]
fn shell_history_cd_vetoes_preselection_and_relative_paths_are_ignored() {
    let f = project_fixture();
    let project = f.path("proj");
    let history = format!(
        ": {NOW}:0;cd {}\n: {NOW}:0;cd relative/proj\n",
        project.display()
    );
    f.file(".zsh_history", history.as_bytes());
    set_mtime(&f, ".zsh_history", NOW - 30 * DAY);
    let mut index = project_scan(&f);
    age(&mut index, NOW - 60 * DAY);
    entry(&mut index, ".zsh_history").modified = NOW - 30 * DAY;
    let out = projects::recognize(&Context::new(&index, 30, false, false, NOW));
    let row = out
        .iter()
        .find(|t| t.path.as_deref() == project.to_str())
        .unwrap();
    assert_eq!(row.activity_source.as_deref(), Some("shell"));
    assert!(row.items.iter().all(|item| !item.preselected));
}

#[test]
fn default_caches_stay_manually_recyclable_without_a_trusted_tool_adapter() {
    let f = Fixture::new();
    f.file(".npm/_cacache/content/blob", b"x");
    f.file(".cargo/registry/cache/blob", b"x");
    let mut index = f.scan();
    entry(&mut index, ".npm/_cacache").bytes = 60 * MB;
    entry(&mut index, ".cargo/registry").bytes = 60 * MB;
    age(&mut index, NOW - 70 * DAY);
    let out = recognize(&index, 30, false, false);
    for id in ["cache:npm", "cache:cargo-registry"] {
        let row = out
            .iter()
            .filter(|t| t.kind == "devCache")
            .flat_map(|t| &t.items)
            .find(|item| item.id == id)
            .unwrap();
        assert!(matches!(row.action, Action::Trash { .. }), "{id}");
        assert_eq!(row.tier, Tier::Regenerable, "{id}");
        assert!(!row.preselected, "{id}");
        assert!(
            row.warnings
                .iter()
                .any(|w| w.contains("回收站") || w.contains("Recycle Bin") || w.contains("Trash")),
            "{id}"
        );
    }
}

#[test]
fn custom_cache_locations_stay_guidance_only() {
    let f = Fixture::new();
    f.file(".npm/_cacache/content/blob", b"x");
    f.file("custom-tool/_cacache/content/blob", b"x");
    let mut index = f.scan();
    entry(&mut index, ".npm/_cacache").bytes = 60 * MB;
    entry(&mut index, "custom-tool/_cacache").bytes = 60 * MB;
    age(&mut index, NOW - 70 * DAY);
    let ctx = Context::new(&index, 30, false, false, NOW);
    let default_node = ctx.node(&f.path(".npm/_cacache")).unwrap();
    let custom_node = ctx.node(&f.path("custom-tool/_cacache")).unwrap();
    assert!(caches::is_default_root(&ctx, "npm", default_node));
    assert!(!caches::is_default_root(&ctx, "npm", custom_node));
    let custom = f.path("custom-tool/_cacache");
    let mut row = Item {
        id: "cache:npm".into(),
        path: custom.to_str().map(str::to_owned),
        tier: Tier::Regenerable,
        action: Action::Command {
            argv: vec!["npm".into()],
            cwd: None,
        },
        preselected: true,
        ..Item::default()
    };
    let before = row.clone();
    assert!(!caches::manual_fallback(&ctx, &mut row));
    assert_eq!(row, before);
}

#[test]
fn whole_volume_view_adds_only_the_current_users_home_categories() {
    let f = Fixture::new();
    let home = f.path("Users/alice");
    f.file("Users/alice/.npm/_cacache/content/blob", b"x");
    f.file(
        "Users/alice/.cache/huggingface/hub/models--Owner--Repo/weights.bin",
        b"weights",
    );
    f.file("Users/alice/.config/Heavy/data.bin", b"data");
    f.file("Users/bob/.npm/_cacache/content/blob", b"x");
    f.file("Users/bob/.config/Other/data.bin", b"data");
    let mut index = f.scan();
    entry(&mut index, "Users/alice/.npm/_cacache").bytes = 70 * MB;
    entry(
        &mut index,
        "Users/alice/.cache/huggingface/hub/models--Owner--Repo",
    )
    .bytes = 120 * MB;
    entry(&mut index, "Users/alice/.config/Heavy").bytes = 1_000 * MB;
    entry(&mut index, "Users/bob/.npm/_cacache").bytes = 70 * MB;
    entry(&mut index, "Users/bob/.config/Other").bytes = 1_000 * MB;
    let plain = recognize_with_home(&index, 30, false, true, None);
    assert!(
        plain.is_empty(),
        "an external disk without the home stays projects/media only"
    );
    let mixed = recognize_with_home(&index, 30, false, true, Some(&home));
    let systems: Vec<&Thing> = mixed.iter().filter(|t| t.kind == "system").collect();
    assert_eq!(
        systems.iter().filter(|t| t.id == "system:coverage").count(),
        1,
        "exactly one volume coverage row"
    );
    assert!(
        systems
            .iter()
            .filter(|t| t.id == "system:coverage")
            .all(|t| t.path.as_deref().map(Path::new)
                == Some(f.path("Users/alice").parent().unwrap().parent().unwrap())),
        "coverage points at the scanned volume root, not the home view"
    );
    let rows = |kind: &str| -> Vec<&Item> {
        mixed
            .iter()
            .filter(|t| t.kind == kind)
            .flat_map(|t| &t.items)
            .collect()
    };
    let caches = rows("devCache");
    let npm = caches.iter().find(|i| i.id == "cache:npm").unwrap();
    assert!(matches!(npm.action, Action::Trash { .. }));
    assert_eq!(
        npm.path.as_deref().map(Path::new),
        Some(f.path("Users/alice/.npm/_cacache").as_path())
    );
    assert!(caches.iter().all(|i| !i.preselected));
    let models = rows("model");
    assert_eq!(models.len(), 1);
    assert_eq!(
        models[0].path.as_deref().map(Path::new),
        Some(
            f.path("Users/alice/.cache/huggingface/hub/models--Owner--Repo")
                .as_path()
        )
    );
    assert!(matches!(models[0].action, Action::Trash { .. }));
    let data = rows("appData");
    assert_eq!(data.len(), 1);
    assert_eq!(
        data[0].path.as_deref().map(Path::new),
        Some(f.path("Users/alice/.config/Heavy").as_path())
    );
    assert!(
        mixed
            .iter()
            .filter(|t| matches!(
                t.kind.as_str(),
                "project" | "media" | "devCache" | "model" | "appData"
            ))
            .flat_map(|t| t
                .path
                .iter()
                .chain(t.items.iter().filter_map(|i| i.path.as_ref())))
            .all(|path| !path
                .replace('\\', "/")
                .to_ascii_lowercase()
                .contains("/users/bob/"))
    );
    assert!(
        mixed
            .iter()
            .all(|t| t.kind != "project" && t.kind != "media")
    );
}

#[test]
fn flatpak_user_inventory_lists_only_verified_deployments() {
    let f = Fixture::new();
    let commit = "a".repeat(64);
    f.file(
        &format!(".local/share/flatpak/app/org.example.Test/x86_64/stable/{commit}/deploy"),
        b"",
    );
    f.file(
        &format!(".local/share/flatpak/app/org.example.Test/x86_64/stable/{commit}/files/bin/test"),
        b"x",
    );
    f.file(
        &format!(".local/share/flatpak/app/org.example.Test/aarch64/beta/{commit}/deploy"),
        b"",
    );
    // Decoys: a runtime, malformed id/commit, and a missing deploy marker.
    f.file(
        &format!(
            ".local/share/flatpak/runtime/org.freedesktop.Platform/x86_64/24.08/{commit}/deploy"
        ),
        b"",
    );
    f.file(
        &format!(".local/share/flatpak/app/not-an-id/x86_64/stable/{commit}/deploy"),
        b"",
    );
    f.file(
        ".local/share/flatpak/app/org.example.Old/x86_64/stable/not-a-commit/deploy",
        b"",
    );
    f.file(
        &format!(".local/share/flatpak/app/org.example.NoDeploy/x86_64/stable/{commit}/other"),
        b"x",
    );
    let mut index = f.scan();
    // Real Flatpak deployments contain symlinks (e.g. active) which a scan
    // intentionally skips; that must not hide the regular deploy marker.
    entry(&mut index, ".local/share/flatpak/app").incomplete = true;
    entry(
        &mut index,
        &format!(".local/share/flatpak/app/org.example.Test/x86_64/stable/{commit}"),
    )
    .incomplete = true;
    let things = recognize(&index, 30, false, false);
    let flatpaks: Vec<&Thing> = things
        .iter()
        .filter(|t| t.id.starts_with("flatpak:"))
        .collect();
    assert_eq!(
        flatpaks.len(),
        2,
        "only the two real app deployments are listed"
    );
    for (arch, branch) in [("aarch64", "beta"), ("x86_64", "stable")] {
        let id = format!("flatpak:org.example.Test:{arch}:{branch}");
        let thing = things
            .iter()
            .find(|t| t.id == id)
            .unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(thing.kind, "app");
        assert_eq!(thing.title, "org.example.Test");
        assert_eq!(thing.items.len(), 1);
        let row = &thing.items[0];
        assert!(matches!(row.action, Action::None));
        assert_eq!(row.tier, Tier::Guide);
        assert!(!row.preselected);
        assert_eq!(
            row.id,
            format!("flatpak:uninstall:org.example.Test:{arch}:{branch}")
        );
        let reason = row.reason.as_str();
        assert!(
            reason.contains("flatpak uninstall --user --noninteractive org.example.Test"),
            "{reason}"
        );
        assert!(
            reason.contains(&format!("org.example.Test/{arch}/{branch}")),
            "{reason}"
        );
        assert_eq!(
            row.restore.as_deref(),
            Some("flatpak install --user <remote> org.example.Test")
        );
        let target = f.path(&format!(
            ".local/share/flatpak/app/org.example.Test/{arch}/{branch}/{commit}/deploy"
        ));
        assert_eq!(row.path.as_deref().map(Path::new), Some(target.as_path()));
    }
    assert_eq!(
        flatpaks[0].path.as_deref().map(Path::new),
        Some(
            f.path(".local/share/flatpak/app/org.example.Test")
                .as_path()
        )
    );
    assert!(
        things
            .iter()
            .all(|t| t.id != "flatpak:org.example.Old:x86_64:stable"
                && t.id != "flatpak:org.example.NoDeploy:x86_64:stable"
                && t.id != "flatpak:not-an-id:x86_64:stable")
    );
}
