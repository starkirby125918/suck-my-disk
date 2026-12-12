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
        let output = smd().args(args).output().unwrap();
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
        let output = smd()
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
    let before = json(smd().arg("scan").arg(&root).arg("--json").output().unwrap());
    fs::hard_link(&first, &second).unwrap();
    let after = json(
        smd()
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
    let translated = smd()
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
    let result = json(smd().arg("scan").arg(&root).arg("--json").output().unwrap());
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
    let result = smd().arg("scan").arg(&fixture.0).arg("--json").output();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
    let output = result.unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(!output.stderr.is_empty());
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["files"], 1);
    assert_eq!(summary["logical_bytes"], 3);
    assert_eq!(summary["errors"], 1);
}
