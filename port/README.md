# Read-only scanner prototype for Windows and Linux

**English** · [简体中文](README.zh-CN.md) · [Plan](../docs/porting-plan.md)

`0.1.0-alpha.1` has two independent entry points. Scan one explicit folder with `smd` in a terminal or select a folder in `smd-gui`. Both read directory entries and metadata only. Scanning leaves the target untouched. The desktop runtime may store its own UI cache.

## Try a local build

Extract the appropriate x86-64 preview into an empty directory. On Windows, run `smd-gui.exe` or `.\smd.exe scan . --json`. On Linux, run `./smd-gui` or `./smd scan . --json`. The GUI accepts a directory at startup or waits for a selection. Use the top right controls to switch language and theme. Press F5 to rescan. Local builds are unsigned and unpublished, with no installer or automatic updates.

Headless Linux needs only the CLI archive. Run it as an ordinary user without a display server, session bus or interactive terminal. It requires no Node, GTK or WebKitGTK. The CLI preview was built on Debian 12 and dynamically links glibc and libgcc. The Linux GUI requires GTK 3, WebKitGTK 4.1 and a graphical session. The Windows GUI requires WebView2.

## Build from source

Start in `port/` in the repository. The workspace uses Rust edition 2024, tested with Windows Rust 1.100.0 MSVC and Linux Rust 1.100.1. Install the MSVC C++ build tools and Windows SDK on Windows or a C linker on Linux. See the additional [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for desktop builds. Default workspace members exclude the GUI.

```sh
cargo build --locked --release -p smd-cli
cargo run --locked -p smd-cli -- scan ./crates --json
cargo run --locked -p smd-gui -- ./crates
```

Use `smd scan --json -- <directory>` for names starting with a dash. Set `SMD_LANG=zh` or `SMD_LANG=en` to control CLI language. With `--json` the summary goes to stdout and diagnostics to stderr.

| Field | Meaning |
|---|---|
| `files` / `unique_files` | Regular file names / distinct full file identities on the volume |
| `directories` | Subdirectories visited, excluding the selected root |
| `logical_bytes` | File length summed once per name |
| `allocated_bytes` | Known allocation counted once per file identity, excluding directory overhead. Cloned and deduplicated extents can still overlap. This figure cannot predict savings from deletion |
| `skipped` / `errors` | Deliberately excluded entries / failures to read or measure entries. Contents of inaccessible directories are unknown |

Exit code `0` means the scan finished under these rules, possibly with exclusions. `1` indicates a root or I/O error, `2` invalid arguments and `3` a partial summary with errors. This summary serves a different purpose from macOS `things --json`.

## Reproduce the checks

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo tree --locked -p smd-cli -e normal,build
```

Commands using `--workspace` require desktop development libraries. On Linux, also run `cargo test --locked -p smd-cli -- --include-ignored` as an ordinary user to check exit 3 for an unreadable subdirectory. Privileged accounts that bypass file permissions invalidate this negative test.

Use Python 3 to create a fresh synthetic folder. The script refuses an existing directory. It creates a 2 MiB file, a hard link and a 3-byte file, then verifies content hashes and the hard link after scanning. The folder stays available for comparison in the GUI.

```sh
python fixtures/sample.py target/Studio target/release/smd
cargo run --locked -p smd-gui -- target/Studio
```

On Windows use `target/release/smd.exe` as the CLI path. The Python command on Linux may be `python3`. Expect 3 names, 2 unique files, 1 subdirectory and 4,194,307 logical bytes. Allocation varies by filesystem. To test headless operation, unset `DISPLAY`, `WAYLAND_DISPLAY` and `DBUS_SESSION_BUS_ADDRESS`, redirect stdin from `/dev/null` and check dynamic dependencies with `ldd target/release/smd` under an ordinary account.

## Scope and limits

- Windows accepts fixed local drives, rejects roots with reparse points, and skips reparse points, offline items and entries with recall flags. Linux needs usable `openat2` (Linux 5.6+) and `/proc/self/fd`. Roots on ext filesystems, XFS, Btrfs, F2FS, tmpfs and OverlayFS are accepted. Other types are rejected. Select a Linux directory under WSL. Both ports avoid following links and crossing mounts.
- Traversal is single-threaded. Deduplication memory grows with unique file count. Deep trees can exhaust file handles. Concurrent changes can affect results. Test only local folders you have permission to read.
- Tests covered Windows, a Debian 12 container with a virtual X11 display, a headless container and the CLI on Ubuntu WSL. Native Wayland, other volume types and distributions remain unverified. No daemon, index, rankings, recognizers, preview, removal or recycling yet.
- The references are the [scan tests](../Packages/DiskCore/Tests/DiskCoreTests/DiskCoreTests.swift) and [CLI encoder](../Packages/DiskCore/Sources/smd/main.swift) at macOS baseline `7cd8dc8`. A real macOS report is still needed. Run `swift test` and `swift run smd things --json` with synthetic data under an isolated macOS 26 test account, then sanitize and check the output before validating compatibility. `SMD_HOME` isolates state only. It does not limit scan scope.
