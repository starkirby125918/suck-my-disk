use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "smd-cli-{}-{}",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn command(&self) -> Command {
        let mut cmd = smd();
        cmd.current_dir(&self.0)
            .env("TMPDIR", &self.0)
            .env("TMP", &self.0)
            .env("TEMP", &self.0)
            .env("SMD_HOME", self.0.join("smd-port"))
            .env("XDG_DATA_HOME", self.0.join("isolated-data"));
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn smd() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_smd"));
    command.stdin(Stdio::null()).env("SMD_LANG", "en");
    for key in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
    ] {
        command.env_remove(key);
    }
    command
}

fn json(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.stdout.iter().filter(|&&b| b == b'\n').count(), 1);
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn help_and_version_need_no_graphical_session() {
    let version = smd().arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        version.stdout,
        format!("smd {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );

    let help = smd()
        .arg("--help")
        .env("LANG", "zh_CN.UTF-8")
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("read-only")
    );

    let zh = smd()
        .arg("help")
        .env_remove("SMD_LANG")
        .env("LC_ALL", "zh_CN.UTF-8")
        .output()
        .unwrap();
    assert!(zh.status.success());
    assert!(String::from_utf8(zh.stdout).unwrap().contains("只读"));
}

#[test]
fn invalid_arguments_never_fall_back_to_a_default_root() {
    let fixture = Fixture::new();
    for args in [
        vec![],
        vec!["reclaim", "--yes"],
        vec!["scan"],
        vec!["scan", "--json"],
        vec!["scan", ""],
        vec!["scan", "a", "b"],
        vec!["scan", ".", "--unknown"],
        vec!["scan", ".", "--json", "--json"],
        vec!["scan", "--"],
    ] {
        let output = fixture.run(&args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn inaccessible_or_invalid_root_has_no_json_result() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("file"), b"keep").unwrap();
    for name in ["missing", "file"] {
        let output = fixture
            .command()
            .arg("scan")
            .arg(fixture.0.join(name))
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
    assert_eq!(fs::read(fixture.0.join("file")).unwrap(), b"keep");
}

#[test]
fn headless_scan_counts_names_and_deduplicates_hard_links_without_modifying_files() {
    let fixture = Fixture::new();
    let root = fixture.0.join("-测试 data");
    fs::create_dir_all(root.join("sub")).unwrap();
    let first = root.join("sub/file");
    let second = root.join("alias");
    fs::write(&first, b"abc").unwrap();
    let before = json(
        fixture
            .command()
            .arg("scan")
            .arg(&root)
            .arg("--json")
            .output()
            .unwrap(),
    );
    fs::hard_link(&first, &second).unwrap();
    let after = json(
        fixture
            .command()
            .current_dir(&fixture.0)
            .args(["scan", "--json", "--", "-测试 data"])
            .output()
            .unwrap(),
    );
    assert!(before["allocated_bytes"].is_u64());
    assert_eq!(
        after,
        serde_json::json!({
            "files": 2, "directories": 1, "unique_files": 1, "logical_bytes": 6,
            "allocated_bytes": before["allocated_bytes"], "skipped": 0, "errors": 0
        })
    );
    let translated = fixture
        .command()
        .arg("scan")
        .arg(&root)
        .env("SMD_LANG", "zh")
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(translated.status.success());
    assert!(
        String::from_utf8(translated.stdout)
            .unwrap()
            .contains("逻辑字节数  6")
    );
    assert_eq!(fs::read(first).unwrap(), b"abc");
    assert_eq!(fs::read(second).unwrap(), b"abc");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn native_paths_and_symlinks_do_not_escape_the_root() {
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let fixture = Fixture::new();
    let root = fixture.0.join(OsStr::from_bytes(b"dir-\xff"));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"abc").unwrap();
    let outside = fixture.0.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    symlink(&outside, root.join("link")).unwrap();
    symlink(&root, root.join("loop")).unwrap();
    let result = json(
        fixture
            .command()
            .arg("scan")
            .arg(&root)
            .arg("--json")
            .output()
            .unwrap(),
    );
    assert_eq!(result["files"], 1);
    assert_eq!(result["logical_bytes"], 3);
    assert_eq!(result["skipped"], 2);
    assert_eq!(fs::read(&outside).unwrap(), b"untouched");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an unprivileged account without DAC override"]
fn unreadable_subdirectory_preserves_other_totals() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let blocked = fixture.0.join("denied");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("hidden"), b"not counted").unwrap();
    fs::write(fixture.0.join("visible"), b"abc").unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    let result = fixture
        .command()
        .arg("scan")
        .arg(&fixture.0)
        .arg("--json")
        .output();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
    let output = result.unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(!output.stderr.is_empty());
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["files"], 1);
    assert_eq!(summary["logical_bytes"], 3);
    assert_eq!(summary["errors"], 1);
}

#[test]
fn conflicting_options_are_rejected_before_scanning_or_loading_state() {
    let f = Fixture::new();
    for bad in [
        "scan . --threads 65",
        "scan . --threads 0",
        "scan . --threads nope",
        "top --root . -n -1",
        "things --root . --days -1",
        "things --root . --root .",
        "reclaim --root . --select 1,,2",
        "reclaim --root . --add 1,1",
        "reclaim --root . --remove 0",
        "reclaim --root . --select 1 --rescan",
        "reclaim --root . --yes",
        "reclaim --root . --plan missing",
        "reclaim --root . --yes --plan ../file",
        "reclaim --root . --plan x --yes --dry-run",
        "reclaim --root . --yes --plan x --add 3",
        "hibernate --root .",
        "uninstall --root .",
        "journal --root . --rescan",
        "history --root . --yes",
        "wake project --root . --yes",
        "update --stage",
        "update --install",
        "update --yes",
        "update --stage new --install --yes",
        "update --install --yes --check legacy",
        "update --check legacy --from new",
        "update --check legacy --channel beta",
        "update --channel beta --channel stable",
        "update --channel preview",
        "update --from --yes",
        "update --from local --url https://example.org",
        "update --check package --key invalid",
        "update --check package --root .",
    ] {
        let result = f.command().args(bad.split_whitespace()).output().unwrap();
        assert_eq!(result.status.code(), Some(2), "{bad} {result:?}");
        assert!(result.stdout.is_empty(), "{bad}");
    }
    assert!(!f.0.join("smd-port").exists());
}

#[test]
fn unverified_offline_update_is_never_staged() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("untrusted")).unwrap();
    let output = f
        .command()
        .args([
            "update",
            "--check",
            "untrusted",
            "--stage",
            "destination",
            "--json",
        ])
        .env("SMD_UPDATE_PUBLIC_KEY", "runtime-key-is-ignored")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(output.stdout.is_empty() && !output.stderr.is_empty());
    assert!(!f.0.join("destination").exists());
}

#[test]
fn multiple_roots_are_scoped_and_nested_inputs_are_not_scanned_twice() {
    let f = Fixture::new();
    fs::create_dir_all(f.0.join("a/nested")).unwrap();
    fs::create_dir(f.0.join("b")).unwrap();
    fs::write(f.0.join("a/nested/x"), b"a").unwrap();
    fs::write(f.0.join("b/y"), b"bb").unwrap();
    let rows = json(f.run(&[
        "scan",
        "b",
        "a/nested",
        "a",
        "b",
        "--threads",
        "2",
        "--json",
    ]));
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["summary"]["logical_bytes"], 1);
    assert_eq!(rows[1]["summary"]["logical_bytes"], 2);
    assert_eq!(rows[0]["volumeId"], rows[1]["volumeId"]);
}

#[test]
fn top_and_bench_use_only_the_requested_tree() {
    let f = Fixture::new();
    fs::create_dir_all(f.0.join("tree/sub")).unwrap();
    fs::write(f.0.join("tree/sub/big"), vec![5; 65536]).unwrap();
    fs::write(f.0.join("tree/small"), b"x").unwrap();
    fs::write(f.0.join("outside"), b"outside").unwrap();
    json(f.run(&["scan", "tree", "--json"]));
    let rows = json(f.run(&["top", "--root", "tree", "-n", "1", "--json"]));
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["isDir"], true);
    assert_eq!(rows[0]["cached"], true);
    assert_eq!(rows[0]["logical"], 65536);
    let sub = json(f.run(&["top", "--root", "tree", "sub", "--rescan", "--json"]));
    assert_eq!(sub[0]["isDir"], false);
    assert_eq!(sub[0]["cached"], false);
    let bench = json(f.run(&["bench", "tree", "--threads", "3", "--json"]));
    assert_eq!(bench[0]["threads"], 3);
    assert_eq!(bench[0]["summary"]["files"], 2);
    assert_eq!(
        f.run(&["top", "--root", "tree", ".."]).status.code(),
        Some(2)
    );
}

#[test]
fn reports_history_journal_and_wake_work_without_a_session() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("tree")).unwrap();
    fs::write(f.0.join("tree/note"), b"text").unwrap();
    let report = json(f.run(&["things", "--root", "tree", "--rescan", "--json"]));
    assert_eq!(report["language"], "en");
    assert!(report["things"].is_array());
    assert!(report["volumeTotal"].is_u64());
    let history = json(f.run(&["history", "--root", "tree", "--json"]));
    assert_eq!(history[0]["scanned"], report["scanned"]);
    for cmd in ["apps", "journal"] {
        assert_eq!(
            json(f.run(&[cmd, "--root", "tree", "--json"])),
            serde_json::json!([])
        );
    }
    assert_eq!(
        json(f.run(&["wake", "project", "--root", "tree", "--json"])),
        serde_json::json!([])
    );
    assert!(json(f.run(&["volumes", "--json"])).is_array());
}

#[test]
fn numbered_preview_needs_a_current_report_and_does_not_modify_the_target() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("tree")).unwrap();
    let path = f.0.join("tree/Demo.AppImage");
    fs::write(&path, b"fixture").unwrap();
    let select = [
        "reclaim",
        "--root",
        "tree",
        "--select",
        "1",
        "--dry-run",
        "--json",
    ];
    assert_eq!(f.run(&select).status.code(), Some(4));
    let apps = json(f.run(&["apps", "--root", "tree", "--json"]));
    assert_eq!(apps[0]["kind"], "app");
    json(f.run(&["things", "--root", "tree", "--json"]));
    let chosen = json(f.run(&select));
    assert_eq!(chosen["items"][0]["id"], apps[0]["items"][0]["id"]);
    assert!(chosen["planId"].is_string());
    assert!(chosen["expiresAt"].is_string());
    let uninstall = json(f.run(&["uninstall", "Demo.AppImage", "--root", "tree", "--json"]));
    assert_eq!(uninstall["items"][0]["id"], chosen["items"][0]["id"]);
    assert_eq!(
        f.run(&["reclaim", "--root", "tree", "--select", "9"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        f.run(&["reclaim", "--root", "tree", "--yes", "--plan", "missing"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(fs::read(&path).unwrap(), b"fixture");
}

#[test]
fn hibernate_only_previews_the_named_projects_rebuildable_output() {
    let f = Fixture::new();
    let project = f.0.join("tree/example");
    fs::create_dir_all(project.join("node_modules")).unwrap();
    fs::write(project.join("package.json"), b"{}").unwrap();
    fs::write(project.join("package-lock.json"), b"{}").unwrap();
    let artifact = project.join("node_modules/blob");
    fs::write(&artifact, vec![7; 21 << 20]).unwrap();
    let preview = json(f.run(&["hibernate", "example", "--root", "tree", "--json"]));
    assert_eq!(preview["items"][0]["tier"], 1);
    assert_eq!(preview["items"][0]["restore"], "npm ci");
    assert_eq!(
        f.run(&["hibernate", "other", "--root", "tree"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(fs::metadata(artifact).unwrap().len(), 21 << 20);
}

#[test]
fn ambiguous_portable_apps_require_an_exact_path_and_never_guess_a_cache_action() {
    let f = Fixture::new();
    for dir in ["left", "right"] {
        let base = f.0.join("tree").join(dir);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("Demo.AppImage"), b"fixture").unwrap();
    }
    let by_name = f.run(&["uninstall", "Demo.AppImage", "--root", "tree", "--json"]);
    assert_eq!(by_name.status.code(), Some(4), "{by_name:?}");
    assert!(by_name.stdout.is_empty());
    let path = f.0.join("tree/right/Demo.AppImage");
    let by_path = json(
        f.command()
            .arg("uninstall")
            .arg(&path)
            .args(["--root", "tree", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(by_path["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        std::path::Path::new(by_path["items"][0]["path"].as_str().unwrap()),
        path
    );
    let keep = f
        .command()
        .arg("uninstall")
        .arg(&path)
        .args(["--root", "tree", "--keep-app", "--json"])
        .output()
        .unwrap();
    assert_eq!(keep.status.code(), Some(4), "{keep:?}");
    assert_eq!(fs::read(path).unwrap(), b"fixture");
}

#[test]
fn numbered_selections_cannot_be_reused_after_language_or_scope_change() {
    let f = Fixture::new();
    for dir in ["one", "two"] {
        let tree = f.0.join(dir);
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("Demo.AppImage"), b"fixture").unwrap();
    }
    json(f.run(&["things", "--root", "one", "--json"]));
    let translated = f
        .command()
        .env("SMD_LANG", "zh")
        .args(["reclaim", "--root", "one", "--select", "1", "--json"])
        .output()
        .unwrap();
    let other = f.run(&["reclaim", "--root", "two", "--select", "1", "--json"]);
    for result in [translated, other] {
        assert_eq!(result.status.code(), Some(4), "{result:?}");
        assert!(result.stdout.is_empty());
    }
}
