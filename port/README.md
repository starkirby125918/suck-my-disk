# Windows and Linux · 0.5.0-beta.2

**English** · [简体中文](README.zh-CN.md) · [Developer handoff](../docs/HANDOFF.md) · [Porting plan](../docs/porting-plan.md) · [Test coverage](../docs/test-parity.md)

**Start with `smd-gui --demo` to explore synthetic data, or `smd things --root . --json` to inspect the current directory.** This fork shares one Rust engine between a standalone command line and a Tauri desktop app. The macOS app has its own implementation and release cycle.

**This beta can change data.** Scans and previews save local state. Execution can move files to the Trash, run a cache tool or permanently erase browser records. Use a test account and a disposable directory first. Keep backups of anything you cannot recreate. See the [test comparison](../docs/test-parity.md) for remaining differences from macOS.

## Download and try it

Download [0.5.0-beta.2 from GitHub Releases](https://github.com/starkirby125918/suck-my-disk/releases/tag/port-v0.5.0-beta.2). The update manifest carries an Ed25519 signature. Windows executables do not carry Authenticode signatures. Extract each portable archive into its own empty directory and run the examples there. New source builds launch the Windows GUI with ordinary user privileges (`asInvoker`) and no startup UAC prompt. The published Beta2 prerelease archives and installers still contain the old administrator manifest until repackaged.

| Target | Package | Requirements |
|---|---|---|
| Windows portable | `smd-windows-x64.zip` | `smd.exe` runs independently. `smd-gui.exe` requires WebView2. |
| Windows CLI installer | `smd-cli-0.5.0-beta.2-windows-x64-setup.exe` | Per user, no WebView2 dependency. |
| Windows desktop installer | `smd-gui-0.5.0-beta.2-windows-x64-setup.exe` | Requires an existing Microsoft Edge WebView2 Runtime. |
| Linux CLI, including servers | `smd-linux-x64.tar.gz` | `smd` needs compatible glibc and system libraries. No desktop, GTK, WebKitGTK, Node, session bus or interactive terminal required. |
| Linux desktop | `smd-gui-linux-x64.tar.gz` | `smd-gui` needs a graphical session, GTK 3 and WebKitGTK 4.1. Tray support depends on the desktop and its indicator libraries. |

Debian 12 offers `smd-cli` and `smd-gui` as separate amd64 `.deb` packages. They can coexist. Servers only need the CLI. For tray support, install `libayatana-appindicator3-1`. From `port/` after building, run `bash packaging/debian.sh cli` or `bash packaging/debian.sh gui` with `dpkg-dev`, `binutils` and Python 3.

### Install on Windows

1. Exit both programs and back up the whole `%LOCALAPPDATA%\smd-port` directory, including SQLite sidecars. Versions 0.4 and 0.5 share schema v3. Moving from 0.3 or earlier upgrades the database. Update both components together. Older binaries cannot open v3. For rollback, preserve the new data separately and restore the old backup.
2. **CLI setup** installs two equivalent commands in `%LOCALAPPDATA%\Programs\SuckMyDisk\CLI` and adds the directory to the user `PATH` when needed. Restart the terminal and check `smd --version` and `suck-my-disk --version`. Use `Get-Command smd,suck-my-disk -All` to check name conflicts. Removal only touches a PATH entry identifiable as the installer's own.
3. **GUI setup** accepts a new private folder on a fixed local drive writable by the current user, such as `D:\Apps\SuckMyDisk\GUI`. Upgrades reuse that location. To change it, uninstall the GUI and reinstall. Setup runs as the current user.
4. Launch via Start, Explorer or `Start-Process .\smd-gui.exe -ArgumentList '--demo'`. Installed and portable GUIs built from this source run with ordinary user privileges and do not request UAC at startup; published Beta2 binaries retain the old behavior. The new build uses the signed-in user's home and state directory, reports limits or guidance for protected/system locations it cannot verify, and never gives the ordinary GUI an administrator token. The CLI also requests no elevation.

If WebView2 is missing, GUI setup stops. Install the Evergreen x64 runtime from [Microsoft](https://developer.microsoft.com/microsoft-edge/webview2/) and retry. The installers do not download it. Uninstall the components separately in Installed apps. Local reports and recovery records remain. Setup was exercised in isolated Wine with simulated runtime detection. Native Windows installation and upgrade validation are pending.

### Windows PowerShell (portable build)

```powershell
.\smd.exe --version
.\smd.exe scan . --threads 4 --json
.\smd.exe things --root . -v
.\smd.exe reclaim --root . --dry-run --json
Start-Process .\smd-gui.exe -ArgumentList '--demo'
```

### Headless Linux

Run from the CLI directory. The subshell isolates environment changes. Redirect standard input to verify that no prompts are needed.

```sh
(
  unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR
  export SMD_LANG=en
  exec </dev/null
  ./smd scan . --threads 4 --json
  ./smd things --root . --json
  ./smd reclaim --root . --dry-run --json
  ./smd journal --root . --json
)
```

### Desktop

On Linux, run `./smd-gui --demo` from the desktop package. The demo uses synthetic data for scanning, cleanup and recovery. On both platforms, launching without arguments lets you select a folder, your home directory or one of eight recent folders. Choosing an entry verifies that the original folder and volume still match. Passing a directory at startup starts its scan. The progress window shows observed file counts and allocated bytes. Press `F5` to rescan.

Browse categories, the disk map and timeline. Select actions, review the affected paths and acknowledge irreversible actions before the native confirmation. Open the journal without a scan by choosing a folder. On Windows, Apps can open Installed apps for system-managed software. The journal opens the Recycle Bin. On supported desktops the tray shows free space and reopens the window.

**Request program exit.** In Projects, select an eligible artifact under `.venv`, `venv`, `node_modules`, `target` or `.build`. Only a single verified executable inside that folder, owned by the current user and not elevated, is eligible. Save your work before checking its full path and PID in the native dialog. Only an explicit request is sent: `SIGTERM` on Linux, or `WM_CLOSE` to the verified main window of the same user and session from the ordinary-permission Windows GUI. It never targets elevated processes or other users' programs. A program may ignore the request or exit with unsaved changes. The app rescans and requires a new preview. It never force-kills the program or retries cleanup automatically.

Automatic refresh is off by default. On the idle overview, the app can rescan changed subtrees, with periodic full scans. On Windows, one native recursive watch covers the scanned folder tree. Other platforms subscribe to at most 256 directories including the root. Incomplete coverage, missed events or a partial index can force a full scan. Whole-volume scans require manual refresh. They recognize projects and media across the volume; when it contains the current user's home, that subtree also gets the normal home categories, while other users' profiles are not borrowed. Removable volumes without the running user's home stay projects-and-media only. No background service catches up while the app is closed.

## Command reference

Use `smd --help` for syntax. Examples use `smd` on the search path. Replace it with `.\smd.exe` or `./smd` when running an extracted binary. Specify `--root <dir>` to keep reports, previews, history and journal on the same scope. Reports otherwise default to the current user's home directory. `SMD_LANG=zh` and `SMD_LANG=en` select the CLI language. For JSON, stdout contains the result and stderr carries diagnostics.

| Command | Behavior |
|---|---|
| `scan <dir>... [--threads N]` | Requires at least one explicit directory. Accepts 1–64 workers. Use `scan --json -- <dir>` for a name beginning with a dash. Nested roots on the same volume are coalesced. |
| `top [path] [-n N] [--rescan]` | Ranks direct children by allocated bytes. Defaults to 25 entries. A cached scan can be up to one hour old. |
| `bench [dir] [--threads N]` | Times index construction. Defaults to 1, 4, 8 and 16 threads. Pass a directory to avoid the default `~/workspace`. |
| `things [volume] [--days N] [--rescan] [-v]` | Generates a fresh report. Project inactivity defaults to 30 days. Recent output and weak rebuild evidence affect selection. |
| `reclaim [volume] [--select 1,2] [--add 3] [--remove 4]` | Previews the chosen items. Numbers exclude guidance rows. Replace the defaults, then add, then remove. |
| `hibernate <project>` | Previews eligible regenerable output for one project, including items you must review manually. Relative project paths are resolved from the scan root. |
| `wake <project>` | Prints restore instructions from completed journal entries under that path. It runs no commands. |
| `apps [--rescan]` | Lists recognized applications in scope. Coverage depends on the local layout. |
| `uninstall <app> [--keep-app]` | Requires a unique supported match. A standalone AppImage can be sent to the Trash. Cache-only mode requires a verified cache. Use system tools for installed packages and Windows programs. Linux home scans list current-user Flatpak deployments under `~/.local/share/flatpak/app`; with a trusted `/usr/bin/flatpak`, an unprivileged home scan and a verified active deployment, a row can be manually selected and previewed for `flatpak --user uninstall` of the exact app/arch/branch. It is never preselected, permanently removes only that installation, keeps user data and shared runtimes, and cannot be restored through SMD. Otherwise rows stay guidance only. On Windows the report lists the current user's non-framework MSIX/Store packages read-only with guidance to uninstall through Windows Installed apps; it does not remove MSIX packages directly. |
| `journal` | Shows up to 500 recent actions in the selected scope, including available recovery IDs. |
| `restore <id>` | Previews restoration to the original location from a Linux journal receipt. Reusing a path or a cleanup plan ID is not supported. |
| `history` / `volumes` | Read daily samples or list recognized local volume roots. Use the positional volume argument to restrict `things` and `reclaim` to external-volume project and media rules. |
| `update [--channel stable or beta] [--from <directory>] [--stage <new-directory> or --install --yes]` | Checks only by default. Supports a signed offline mirror. Choose either staging or installation. |
| `update --check <bundle> [--stage <new-directory>]` | Checks a local update bundle. Explicit staging writes into a new directory without starting the program. |

## Review, confirm and recover

1. Start with `smd things --root <dir> -v`. Read the proposed action, its reason, warnings and restore information. A low file age or a matching video alone cannot establish that source material is disposable.
2. Preview with `smd reclaim --root <dir> --dry-run --json`. For example, use `--select 2,5 --remove 5` only after checking the actual numbers. Numbered selection requires the same cached report, scope, language and days. To refresh, rerun the report and choose again.
3. Inspect `items`, `warnings`, `planId` and `expiresAt`. Only after approval, repeat the same command and target with `--yes --plan <planId>`. Remove selection flags, `--dry-run`, `--threads` and `--rescan`. A plan expires after 10 minutes. Rescanning can invalidate it earlier. A bare `--yes` is rejected.
4. Press `Ctrl+C` once to request cancellation. A second interrupt forces exit. Inspect `journal --root <dir>` for `done`, `skipped`, `failed`, `stopped`, `interrupted` or `review`. Earlier steps can remain complete. If a move returns `review`, inspect the original location and Trash manually. Do not retry it.
5. Before emptying the Trash, check the journal for a recovery ID. If no receipt is available, use the system Trash. `wake` displays rebuild advice only. **Tool cleanup and browser erasure cannot be undone through the Trash.**

### Restore on Linux, including headless servers

1. Run `smd journal --root <dir> --json` for the original scan root. Under `recoveries[]`, find the matching path with `restored` set to false and copy its `id`.
2. Run `smd restore <id> --root <dir> --json` and verify `recovery.path`, `planId` and `expiresAt`. Keep the original root, user account and state directory.
3. Only after approval, run `smd restore <id> --root <dir> --yes --plan <planId>` with this specific restore preview. The single-use plan expires after ten minutes. Check the destination and journal afterward.

Alternatively, select Restore to original location in the desktop journal and check the native prompt. A conflicting destination, a changed parent or modified Trash files can block restoration. The app will not recreate a missing parent or overwrite any entry. Keep the payload and `.trashinfo` together. Some items, such as externally linked files, may require manual recovery. Windows recovery uses the system Recycle Bin.

### What can change

- **Files.** The executor rescans and checks the selected targets, volume and file identities, Git state and process information. File and directory cleanup uses recycling, including rebuildable project output. Process checks can miss open handles. Close applications first. An unverifiable action may be skipped.
- **Caches.** Direct tool execution is limited to verified Linux `bun` and `uv` adapters with a trusted executable, expected cache layout and enforced Landlock write limits. If Bun is confirmed absent, a home scan may offer manual recycling of the verified, unshared default `.bun/install/cache`. Custom paths, unknown layouts or a tool that appears after preview block this fallback. When no verified adapter applies, default npm, pnpm, Yarn, pip, Cargo registry and Puppeteer cache folders may also be manually recycled; they are never preselected, and programs using them should be closed first.
- **Browser profiles.** Close the browser and back up the profile. Some Chromium and Firefox family profiles support manual erasure of local history, cookies, form entries or Chromium download lists. Erasing cookies can sign you out. The reader limits candidate SQLite databases to 8 MiB. Only exact version and schema matches qualify. Tests used synthetic databases. Real profiles with extra tables, active journals, WAL or locks may receive guidance only. Preview each operation on the same database separately. No password or bookmark deletion is offered.
- **Media and models.** Only a complete folder of at least 300 consecutively numbered PNG or baseline JPEG frames with at least 50 MB allocated can be selected for recycling. The scanner reads each candidate frame in full, up to 8 MiB per file, to check image structure and matching dimensions. It does not decode pixels. Gaps, EXIF, other files, links, subdirectories, tracked files or incomplete checks block the folder action. A video match is only a hint. Frames are never preselected. Back them up before choosing the folder. Ollama models remain guidance only, with the exact `ollama rm` and `ollama pull` commands for each model. Cached repository folders in the default Hugging Face and ModelScope stores, LM Studio model folders, and verified standalone GGUF files can be moved to the Trash manually. Close programs using a model first and confirm it can be downloaded again; nothing is preselected.

## Interpreting results

`scan --json` returns a single summary for one root. Multiple inputs return a list of per-root summaries. `things --json` returns a report with `things[].items[]`. Field and action shapes follow the Swift model where possible. A full comparison against real macOS reports remains outstanding.

| Field | Meaning |
|---|---|
| `files` / `unique_files` | Names of regular files and distinct file identities on this volume. |
| `directories` | Detected directories below the root. An unreadable directory may be listed without its contents. |
| `logical_bytes` / `allocated_bytes` | Length per name and known allocations per file identity, excluding directory overhead. Clones or shared extents can still overlap. |
| `skipped` / `errors` | Intentional exclusions and read or measurement failures. |

A hard link can appear in several subtrees. Avoid adding their sizes. The preview's `recycledBytes` counts each allocation moving to the Trash once. `linkedBytes` is the portion with remaining links outside the selection, already included in that total. `freed` is the conservative estimate of immediate savings, currently zero. Other writers can also change free space.

Exit codes are `0` for success under the exclusion rules, `1` for runtime or I/O errors, `2` for invalid arguments, `3` for partial results or unfinished items, `4` for unsupported actions or rejected plans, and `130` for interruption. A partial scan can still emit valid JSON. Deliberately skipped links alone do not trigger `3`.

## Local data and limits

**Upgrading from 0.3 or earlier.** Close both components and back up the whole state directory. Opening v1 or v2 upgrades the database to v3 while retaining history, journal, recent roots and recovery receipts. Rescan to replace old snapshots. New indexes, reports and daily history use 256 KiB parts within a single transaction to avoid SQLite's `string or blob too big` error on large scans. If saving fails, you can still browse the desktop results in read-only mode. Check the error details, free space and write access to the state directory, then rescan before cleanup.

- **Storage.** The CLI and desktop share `smd.sqlite`, including snapshots, history, short-lived plans, recent folders, recovery receipts and action records. Linux uses `$XDG_STATE_HOME/smd-port` or `$HOME/.local/state/smd-port`. Windows uses `%LOCALAPPDATA%\smd-port`. An absolute `SMD_HOME` overrides the state location for ordinary users. Elevated Windows processes refuse that override. Unset it before launching. It does **not** restrict the scan or redirect the Trash. Use a private local directory outside your test tree.
- **Privacy.** Reports can read selected metadata and file headers, app manifests, profile databases and local activity timestamps. The state, journal and JSON can reveal paths, titles, restoration instructions and usage patterns. Redact exports. Back up the state with both programs closed, including SQLite sidecar files. Volume locks can live in the runtime or temporary directory. WebView preferences and caches are separate. Clear recent folder shortcuts in desktop Settings to hide those entries while preserving files, reports, history and receipts. Exit requests check local process identities. Linux recycling and recovery may read an entire file or directory to check its contents.
- **Linux.** Requires [`openat2`](https://man7.org/linux/man-pages/man2/openat2.2.html) on Linux 5.6+ and `/proc/self/fd`. The scanner allows ext, XFS, Btrfs, F2FS, tmpfs, OverlayFS, FAT, exFAT and kernel ntfs3. Network shares and FUSE roots are unsupported. [Trash](https://specifications.freedesktop.org/trash/latest/) uses `$XDG_DATA_HOME/Trash` or `$HOME/.local/share/Trash` on the same volume, or a verified volume-local `.Trash/$uid` or `.Trash-$uid`. If unavailable, the move fails.
- **Windows.** Scan local fixed or removable drives. Reparse points and offline or recall-marked objects are excluded. Recycling is limited to a desktop Shell on local fixed NTFS, with ordinary drive-letter paths below 260 UTF-16 code units. The Shell veto and outcome checks were tested with simulated callbacks and an isolated Windows 11 VM: recycle/restore, disabled bins and over-quota targets were verified without permanent deletion.
- **Both.** Scans stay on the selected volume and avoid following links. Protected paths, including `.ssh`, `.gnupg` and `.dsh`, are skipped. No privileged helper is installed. Index memory grows with entry count. Not every filesystem, native Wayland session, removable drive or distribution has been tested.

## Software updates

From 0.4 or earlier, manually install a key-enabled 0.5 build once. Open **Settings → Software updates**. The default channel matches the build. Stable accepts final versions only. Beta also accepts newer stable versions. Scheduled checks start at least 30 seconds after launch, repeat every 24 hours and retry failures after an hour. Preferences and the last check time persist locally. Only automatic checking is on by default.

- Checks contact this fork's [GitHub Releases](https://github.com/starkirby125918/suck-my-disk/releases) and send the app version without scan data. Turn off scheduled checks to use manual checks only. For HTTP 403, check network policy or use a local mirror. HTTP 429 or a rate-limit header indicates throttling. Demo mode does not check. Builds without an embedded public key disable updates.
- Scanning, cleanup, pending previews and read-only reports pause updates. Downloads are held in memory for this session; a Windows handoff also writes verified installers to an app-owned cache under local app data. Review the notes and install immediately or confirm installation on exit in the native dialog. The exit grant requires a downloaded, verified release to take effect. Preference changes revoke it. Reopen the application after the update. At startup, a key-enabled build removes its own verified installer cache folders whose version is no newer than the running build; newer, unrecognized or in-use entries stay.
- Registered Windows components hand off to the same desktop user's installer. Optionally include an existing CLI. Check both versions after the installers finish. Each component attempts rollback independently on installation failure. If the administrator and desktop identities differ, use a normal terminal as the original user. Windows portable users can stage files and switch versions manually.
- For Linux `/usr/bin` installations, use a configured trusted APT repository. System policy controls unattended upgrades. Local builds never add a repository. User-owned Linux portable copies exchange one component in place and keep `smd.previous-*` or `smd-gui.previous-*`. Failed postchecks trigger a rollback attempt. Self-replacement refuses root, shared files, unsafe parent directories and system locations.
- Before in-app installation, an existing SQLite database is backed up to `before-<version>-*.sqlite` under the state directory. Backup failure stops installation. Before restoring, close both programs and save the current state to retain any newer journal entries. Windows setup caches and previous copies remain local; only stale verified setup caches are pruned at startup as described above. Back up manually before system package upgrades or manual installations.

```sh
smd update --json
smd update --channel stable
smd update --stage ./next-version
smd update --from ./signed-mirror --channel beta --json
```

To install, repeat with `--install --yes` and omit `--stage` and its directory. This selects the newest eligible release at invocation. Use `--from` to pin a release mirror containing `smd-update.json`, `smd-update.json.sig` and the relevant components. Local mirror mode never falls back to the network. Staging requires a new directory. Linux staged files have no execute bit. The current version and downgrades are rejected. On Windows, `pending: true` means the handoff was accepted. Verify the version on the next launch.

Maintainers can use [release.py](packaging/release.py) to build, assemble and verify seven packages and [apt_repo.py](packaging/apt_repo.py) to prepare a separately signed local repository. Sign the exact manifest bytes and use release tags `port-v<version>`, marking Beta builds as prereleases. The signed notes and metadata expire in 30 days by default, at most 90. The packaging tools never upload files. For the first install, establish trust independently of the downloaded directory.

### Legacy offline format

A verification directory contains `release.json`, `release.json.sig`, `SHA256SUMS` and the appropriate archive. The checker verifies an Ed25519 signature, release metadata, hashes and archive layout. Builds without `SMD_UPDATE_PUBLIC_KEY` embedded at compile time refuse verification. A runtime variable cannot supply trust. The Linux CLI checks the CLI package. In desktop Settings, verify the GUI bundle and choose a parent directory to stage it. The app rechecks the signature and reviewed package identity before extraction.

Example for a properly signed bundle in `./bundle`. The destination argument is optional. It must be a new directory under a private, writable parent outside the bundle. No download, automatic replacement or launch occurs.

```sh
smd update --check ./bundle --json
smd update --check ./bundle --stage ./next-version --json
```

Maintainers can run `cargo run --locked --release -p smd-engine --example update_preflight -- <release-directory>` from `port/` to check all three portable archives against the distribution checksums, version markers, executable headers and layout. Check the four installers separately. This offline check never signs or runs payloads. Only a stable build accepts `--draft <new-directory>` to prepare a separate unsigned 30-day update manifest for review. Staging rechecks the entire signed manifest, including the other platforms' entries.

## Build from source

Start in `port/` with Rust edition 2024 and a C/C++ toolchain for bundled SQLite. On Windows use the MSVC toolchain and Windows SDK. On Linux install a compiler, linker and build tools. The default Cargo workspace selection excludes the GUI.

```sh
cargo build --locked --release -p smd-cli
cargo run --locked -p smd-cli -- scan ./crates --threads 4 --json
cargo run --locked -p smd-cli -- things --root ./crates --json
```

Desktop builds also need the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/). On Debian, check `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `libxdo-dev`, `librsvg2-dev`, `libssl-dev` and `pkg-config`. Debian 12 runtime packages include [`libwebkit2gtk-4.1-0`](https://packages.debian.org/bookworm/libwebkit2gtk-4.1-0) and [`libayatana-appindicator3-1`](https://packages.debian.org/bookworm/libayatana-appindicator3-1).

```sh
cargo build --locked --release -p smd-gui
cargo run --locked -p smd-gui -- --demo
```

On Windows, launch the GUI with Explorer or PowerShell `Start-Process .\target\release\smd-gui.exe -ArgumentList '--demo'` instead of the Linux `cargo run` examples. A non-elevated Cargo process can return Windows error 740. The desktop test harness runs as the invoking user.

### Windows installer builds

For public Windows builds, use a separate Cargo registry and temporary folder outside user profiles. Build from a fresh target directory with Rust path remapping. Native dependencies can retain [paths that rustc cannot remap](https://doc.rust-lang.org/rustc/remap-source-paths.html). Release assembly rejects Windows executables containing user profile paths in UTF-8 or UTF-16LE.

Run from the repository root with Python 3.11+, Unicode NSIS 3, MSVC x86 and x64 build tools, the Windows SDK, CMake and NASM. This example keeps the beta in a separate build directory. The packaging step refuses an existing installer filename. `--check` inspects existing packages without running them.

```powershell
cargo build --manifest-path port/Cargo.toml --target-dir port/target/auto-release --release --locked -p smd-cli -p smd-gui
python -B port/packaging/windows.py both --out windows-052 --release port/target/auto-release/release
python -B port/packaging/windows.py both --out windows-052 --release port/target/auto-release/release --check
```

Find the files in `port/target/windows-052`. If you used the default Cargo output, run `python -B port/packaging/windows.py both` and `python -B port/packaging/windows.py both --check` instead.

## Reproduce the checks

Return to `port/`. Run in a disposable test account. Keep the synthetic root separate from the state and Trash directories. On Windows replace `target/release/smd` with `target/release/smd.exe`. Use Python 3.10+ and Node for the fixture scripts.

**Headless checks.** Inspect dependencies and run the default workspace tests. The acceptance script uses temporary data and exercises real Linux file moves. The stress script creates and removes its own temporary tree, checks independent totals and hashes, and signals only its test subprocess.

```sh
cargo test --locked
cargo tree --locked -p smd-cli -e normal,build
python fixtures/acceptance.py target/release/smd
python fixtures/stress.py target/release/smd --files 100000 --threads 1 4 8
```

On Linux also run `ldd target/release/smd` and `cargo test --locked -p smd-cli -- --include-ignored` as an ordinary user to exercise access denial without privilege overrides.

**Desktop checks.** Workspace-wide checks require desktop development libraries. The Node tests simulate the browser bridge. Also run the GUI on the target desktop and compare `target/Studio` with the CLI. The sample script requires a new folder and leaves it for inspection.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
node --test fixtures/gui.test.js
python fixtures/sample.py target/Studio target/release/smd
cargo run --locked -p smd-gui -- target/Studio
```

### Large directories and version comparison

Place the same `scan_profile.rs` under `smd-engine/examples/` in both checkouts. In each, run `cargo build --release --locked -p smd-engine --example scan_profile`. Use `python -B fixtures/compare_scans.py <old-example> <new-example> --files 30000 --threads 1 8 --rounds 5`. After warmup, the script alternates builds on one synthetic tree, comparing native paths, identities, times, links, allocations, errors and recognition. It normalizes live free space only during classification and checks the cache against the original values.

In 0.4.0-beta.1 compared with 0.3.0-beta.1, the median combined time for indexing, recognition and index storage with eight workers fell from 1.103 to 0.900 s on Windows and 0.217 to 0.139 s in Debian. Node digests, report digests and independent counts matched. These timings exclude the GUI, saving the full report and cache reads. The CLI measurements below are a separate experiment.

Run `cargo test --release --locked -p smd-engine --lib -- store::snapshot::tests --include-ignored --test-threads=1` for the default limit tests. Allow about 1 GiB of memory and 1.1 GB of temporary space. On Windows, `python -B fixtures/windows_safety.py target/release/smd.exe` leaves the host Recycle Bin alone. Live Shell tests require a separate Windows Sandbox guest. Run `python3 -B fixtures/linux_gui.py /usr/bin/smd-gui` for Linux desktop tests. See the script for dependencies.

### 100,000-file stress test

The 100,000-name fixture had 99,998 distinct files, 426 subdirectories and 143,759,131 logical bytes. On both platforms, all three worker counts matched the independent manifest, access denial returned `3`, interruption returned `130` and the original manifest remained unchanged.

| System | Allocated bytes | 1 / 4 / 8 workers, seconds | Highest sampled resident memory, bytes |
|---|---:|---:|---:|
| Windows 11 x64 | 5,412,640 | 9.9244 / 3.6452 / 2.8757 | 41,390,080 |
| Debian 12 x64 container | 29,310,976 | 0.6836 / 0.4698 / 0.4674 | 27,328,512 |

These are single runs of 0.4.0-beta.1 with `stress.py`. They include process startup and writing the index. Filesystems, background load and OS caches differed. Use the figures as local baselines only. See [test coverage](../docs/test-parity.md) for verification scope and gaps.
