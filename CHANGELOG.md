# Changelog

**English** · [简体中文](CHANGELOG.zh-CN.md)

All notable changes to SuckMyDisk. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[semantic versioning](https://semver.org/).

## [Unreleased]

### Added

- **Windows and Linux `0.6.0-beta.1` local release candidate.** [The desktop app and standalone CLI](port/README.md) share a local index, history and journal. The CLI installer adds `smd` and `suck-my-disk` to the user PATH. GUI setup offers a directory choice and checks for WebView2. The Windows GUI runs with ordinary user privileges (`asInvoker`) and no startup elevation. Linux can preview and confirm uninstall of the exact user-level Flatpak app/arch/branch while preserving user data and shared runtimes. Windows lists current-user MSIX/Store packages read-only with guidance to Windows Installed apps. Browser fallbacks give native cleanup guidance; Hugging Face and Ollama rows provide terminal guidance without automatic execution. Windows uses a native recursive watcher (not limited to 256 directories), whole-volume scans include the current user home categories, project activity reads Codex session cwd and shell cd timestamps, verified default caches and model repositories can be manually recycled, stale installer caches are cleaned at startup, and Windows exits request uses the same user and session only for verified non-elevated programs. Windows files still lack Authenticode signatures.
- **Beta 2.** Update errors distinguish HTTP access denial, rate limiting and missing release files. Packaging checks Windows executables for embedded user profile paths.
- **Updates.** Check this fork’s stable or beta releases with `smd update` or in Settings. Verify signed releases from GitHub or a local mirror. Registered Windows installers can upgrade the current user’s components. Linux portable binaries support atomic replacement and a retained previous copy. System packages use APT. Windows files still lack Authenticode signatures.
- **Large scans.** Reduced repeated metadata and Git lookups. Split indexes, reports and daily history into 256 KiB parts to avoid exceeding the SQLite row limit. Back up the state directory and upgrade both components together. Older builds cannot read schema v3. If saving fails, desktop results remain available for read-only browsing.
- **Review and recovery.** Previews show space moving to the Trash and bytes still linked elsewhere. Eligible Linux items have a recovery ID for `smd restore <id>` or the journal. Restores never overwrite an existing name. Windows opens the system Recycle Bin. CLI cleanup and restoration each require their own `--yes --plan <id>`. Tool cleanup and browser record erasure can be irreversible.
- **Desktop.** Added recent folders, live scan counts and on Linux a separate confirmation to request exit from an eligible project program. This never retries cleanup automatically. Windows can open Installed apps. Settings can verify and stage a signed offline bundle if a trusted key was embedded at build time.

## [0.10.2] - 2026-12-01

Requires macOS 26 or later on Apple silicon or Intel. Signed with Developer ID and notarized by Apple. Upgrading from 0.10.1 keeps your existing index and needs no full scan.

### Added

- **Keep the Dock clear while minimized.** Turn on the new switch in Settings to hide SuckMyDisk from the Dock when all windows are minimized or closed. The menu bar item stays available, and opening a window brings the Dock icon back. The switch is off by default.

## [0.10.1] - 2026-11-29

### Fixed

- **bun cache** could fail with `exit 1: error: No package.json was found for directory "/"`. bun's `pm cache rm` only runs inside a project, and an app opened from Finder works in `/`. The item runs that command from a small project of the app's own, but only when `bun pm cache` names the same folder it lists. The plan records the canonical folder it verified, and the executor checks it again right before cleaning — asking bun from the same project and environment — and skips when the answer moved, a parent folder became a symlink, or the folder is no longer a directory (a regular file that took its place is left alone), or a different folder now sits at that path (its device and inode are recorded). A report saved before this check existed is skipped too; scan again. When bun is not installed the folder is deleted, and that fallback carries the same protection: it must still be the verified directory, not a symlink, a regular file, a replacement folder, or a folder reached through a redirected parent; and if bun has become available by the time it runs (installed since, or the CLI sees a different PATH than the app), nothing is deleted and it asks for a fresh scan. With the cache moved elsewhere (`$BUN_INSTALL`, `$XDG_CACHE_HOME`, a bunfig `cache`) the item only guides, and guiding items are never ticked. An item is preselected only when the index says every file in the cache is older than seven days and nothing is using it (through either spelling of its path); without that evidence it stays unticked and says why. The estimate is a conservative lower bound: how much of the shared hard-link data comes back is unknown.

## [0.10.0] - 2026-11-23

### Added

- **`smd` comes with the app.** The command line is now inside SuckMyDisk (`Contents/Helpers/smd`) and updates with it, so it is always the same version as the app. Installing the app with Homebrew puts `smd` on your `PATH`. Otherwise open Settings → **Command Line** and click **Install**: that links `/usr/local/bin/smd` to the app's copy (it takes an administrator password once). The same section points out an older `smd` your shell may find first, such as Homebrew's separate `smd` formula, which doesn't update with the app.

## [0.9.1] - 2026-11-23

### Fixed

- The Clean Up page could keep showing Stop after the run had finished, so it couldn't be closed. A second after the run ends, the page is now redrawn from the result: the button shows Done, and the list scrolls to the first item that wasn't cleaned.

## [0.9.0] - 2026-11-23

### Added

- The overview's "You can safely free" card has a **See the N items** link that lists every ticked item, grouped by project or cache, with what each frees; untick anything there before cleaning. Clicking **N selected** in a list's bottom bar shows the same list ([#4](https://github.com/kadaliao/suck-my-disk/issues/4)).

## [0.8.1] - 2026-11-22

### Fixed

- When a scan keeps Clean Up disabled, the selection bar now shows which disk is being scanned and when cleanup becomes available.

## [0.8.0] - 2026-11-22

### Added

- When a program is using a cleanup item, the app shows its name and PID. Choose Skip Item or Force Quit and Continue. Cleanup checks the item again after the program exits.

### Fixed

- The cleanup button now changes from Stop to Done when the run ends. Click Done or press Return to go back.

## [0.7.1] - 2026-11-15

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Fixed

- Adding an item to Clean Up from the Whole Disk map opened the Clean Up
  sheet with that item out of sight: it is often in the last group (your own
  files, to the Trash), below what the list shows. The sheet now scrolls to
  it and marks it.

## [0.7.0] - 2026-11-15

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Added

- **The timeline breaks a day down thing by thing.** Below the charts, each
  project, render folder, dev cache, model and app data folder shows what it
  used that day and how much it grew or shrank since the last day before it
  with a record, biggest changes first, so you can tell which project or cache
  grew. Things that are new that day, or gone since the day before, are
  marked. It starts on the latest day; click a bar to pick another. It reads
  the history SuckMyDisk already keeps, so earlier days can be opened too.
- **The Whole Disk map does more than show.** Click a file for a preview with
  its cover, path and size; right-click any block to show it in Finder. A
  block that is an item in one of the lists (a large file, a project's
  `node_modules`, an app's data folder) can be added to Clean Up from there:
  it is ticked and the Clean Up sheet opens, so it goes the same way as from
  its list. The map never deletes anything by itself.
- **Covers in Large files.** Each file shows its cover as Quick Look draws it
  (a video's frame, a PDF's first page, a photo), with the group's icon until
  it is ready. Covers are made only for files on screen and kept in memory;
  none for files iCloud hasn't downloaded or, without Full Disk Access, in the
  privacy-protected folders.

## [0.6.4] - 2026-11-12

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Changed

- Nothing in the app or in `smd` changed since 0.6.3. Releases are now
  notarized with an App Store Connect API key instead of a keychain profile,
  and this is the first one built that way.

## [0.6.3] - 2026-11-12

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Added

- **Uninstall system apps without a password.** Apps from the App Store or an
  installer belong to the system, so Finder asked for an administrator
  password every time one was uninstalled. A new switch in Settings installs
  a small helper that runs with administrator rights: macOS asks you to allow
  it once (System Settings → Login Items & Extensions), and after that such
  apps go to the Trash like any other. The helper does one thing, moving an
  app in the Applications folder to your own Trash, and answers only this
  copy of SuckMyDisk (checked by signature) for an administrator account. It
  is off until you turn it on; if it can't move an app, Finder is asked as
  before. `smd` keeps using Finder.

### Changed

- **What is ticked gets cleaned: no more "changed in the last 7 days".**
  Clean Up used to skip items changed in the last 7 days ("changed …; can be
  cleaned after …"), even the pip cache it had ticked itself: a download
  cache changes every time it is used, so the day never came. How recently
  something changed now only decides what is ticked by default (artifacts of
  active projects and freshly rendered frames are not), and your own files
  carry a warning when they changed this week; every ticked item is cleaned.
  The CLI's `--force`, which lifted only that rule, is gone.
- **Uninstalling stops what the app left running in the background.** VPNs
  and security tools install a service that starts at boot, keeps running
  after the app is closed, and can't be quit by hand; uninstalling was
  skipped with "is running; quit it first", helper or no helper. Now only an
  app that is open has to be quit first, and what it left in the background
  is stopped as part of the uninstall. A service that runs as root is stopped
  by the uninstall helper (Settings → Uninstall system apps without a
  password), and the launch files in `/Library/LaunchDaemons` and
  `/Library/LaunchAgents` that point into the app go to the Trash with it;
  without the helper the item is skipped and says to turn it on.
### Fixed

- After a Clean Up run the button at the bottom could still say Stop, with no
  Done, although the title already said the run had ended. Both buttons now
  stay in place and the run only decides which one shows.

## [0.6.2] - 2026-11-12

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Fixed

- Uninstalling an app that belongs to the system (App Store, installers)
  could leave Clean Up stuck with no way out but quitting: SuckMyDisk waited
  up to 10 minutes for Finder's password dialog without saying so, and Stop
  was greyed out on the last item and could not interrupt the one running.
  The page now says when Finder is waiting for you, the wait is 2 minutes,
  and **Stop** is always available and interrupts the running item (a cleanup
  command or the wait for Finder is ended; what already went stays gone).
  `smd reclaim` and `smd uninstall` do the same on Ctrl-C, and the journal
  records such an item as `stopped`.

## [0.6.1] - 2026-11-10

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Fixed

- After a Clean Up run, the page could stay on "Getting ready…" with a greyed
  out Stop button and no Done button, although everything had been cleaned;
  the only way out was to quit SuckMyDisk. The title and the button now
  redraw on their own when the run ends.

## [0.6.0] - 2026-11-09

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Added

- **Large files.** A new section lists big files in your home folder that no
  other section explains: installers and disk images (with a note when the app
  is already installed), virtual machines, videos, audio, archives, model
  weights (a sharded model as one folder), apps outside Applications, and
  anything else of 100 MB or more. Each shows when it was last opened and
  where it was downloaded from. Your Library, dot folders, git-tracked files
  and anything another section lists are left out. Nothing is preselected;
  what you pick goes to the Trash.
- **Browsers**, under a new Privacy heading. For each profile of Chrome, Edge,
  Brave, Arc, Dia, Vivaldi, Opera and other Chromium browsers, and of Firefox,
  Zen, LibreWolf, Waterfox and Floorp: browsing history, download history,
  cookies, autofill form entries, the last session's tabs, and the cache.
  Records are erased from the browser's own databases in one transaction and
  shown as a count rather than a size. They are never preselected, and are
  skipped while the browser is open. Passwords, bookmarks, addresses, cards and
  extensions are never touched. Safari gets its cache, plus instructions for
  its history and cookies, because only Safari clears them on your other
  devices too. Browsers that were removed but left their data are listed as
  such.
- `smd things` lists both, and shows erased records as `✕` with their count.

## [0.5.4] - 2026-11-09

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Added

- **Language and appearance in Settings.** Settings (⌘,) has a General
  section: **Appearance** picks Light, Dark or the system's, and changes at
  once; **Language** picks 简体中文, English or the system's. A new language
  shows after the app reopens, which **Relaunch Now** does in a second or two
  with scan results kept; the lists are rewritten in the new language right
  after. The `smd` command keeps following the system language.

## [0.5.3] - 2026-11-09

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Changed

- **Clean Up has its own page.** Once you confirm, the whole window shows the
  run instead of a small progress pill at the bottom: a ring that fills in item
  by item in each kind's color, the space freed so far (measured from the
  disk's free space as it goes), and every item with what happened to it. When
  the run ends, the same page shows the result, replacing the result sheet,
  and says how much went to the Trash and is freed only once you empty it.
  **Stop** finishes the running item and leaves the rest alone.

## [0.5.2] - 2026-11-08

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. Copies of 0.5.0 and later get this release through the in-app
update. The index format is unchanged, so upgrading needs no rescan.

### Fixed

- Opening an external disk's page while that disk was being scanned could
  freeze the window for good (spinning cursor, 100% CPU) until SuckMyDisk was
  force-quit. The list on that page no longer lays itself out lazily, and the
  scan's file count now redraws only its own label instead of the whole page.

## [0.5.1] - 2026-11-08

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. The app works exactly like 0.5.0; copies of 0.5.0 get this release
through the in-app update, the first one delivered that way. The index format
is unchanged, so upgrading needs no rescan.

### Added

- **Homebrew.** `brew install --cask kadaliao/tap/suck-my-disk` installs the
  app and `brew install kadaliao/tap/smd` the command line, from the
  [kadaliao/homebrew-tap](https://github.com/kadaliao/homebrew-tap) tap.

## [0.5.0] - 2026-11-08

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. The index format is unchanged, so upgrading needs no rescan.

### Added

- **Apps.** A new section lists every app in Applications with the data it
  keeps in your Library (Application Support, Caches, Containers, Group
  Containers, Preferences, saved state, cookies, launch agents), largest
  first, with when you last opened it. Each app can be **uninstalled**, the
  app and all its data moved to the Trash where you can put them back, or
  kept while only its **caches** go: caches, logs, saved window state and
  Electron apps' cache folders. Nothing is preselected, and both are skipped
  while anything runs from the app. Picked by hand they don't wait out the
  7-day rule, since opening an app changes its folders. Apps that belong to
  the system (App Store, installers) are moved by Finder, which asks for your
  password. Warnings say when an app installed components for every user,
  came from Homebrew, or is managed by Setapp.
- `smd apps` lists installed apps; `smd uninstall <app>` uninstalls one
  (`--keep-app` clears only its caches), as a dry run until you add `--yes`.
- **Updates itself.** About once a day SuckMyDisk asks GitHub for the latest
  release. A newer one is downloaded in the background and installed only if
  it matches the release's `SHA256SUMS` and is signed with the project's
  Developer ID and notarized by Apple. It installs while SuckMyDisk is in the
  background with its window closed and nothing is scanning or cleaning, and
  reopens in a second or two, still in the menu bar; while you're using it,
  the sidebar and the menu bar panel offer **Relaunch to Update**, and
  quitting installs it. Full Disk Access carries over. **Check for Updates…**
  is in the SuckMyDisk menu, and Settings (⌘,) turns automatic checks or
  automatic installs off. This is the last version you download by hand.

### Changed

- SuckMyDisk now makes one kind of network request: the update check above,
  to GitHub. It sends only the app's version; nothing about your disk leaves
  the Mac.
- Clean Up refuses anything System Integrity Protection guards, and never
  removes `/Library`, `/Applications/Utilities`, the Applications folders
  themselves, or the `~/Library` folders that hold many apps' data.
- The Clean Up sheet lists uninstalls in their own group, and puts items that
  only move things to the Trash under "Move to Trash".

### Fixed

- Every reclaim list opens its first groups. Only the first list you visited
  did; the others opened collapsed.

## [0.4.1] - 2026-11-07

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. The index format is unchanged, so upgrading needs no rescan.

### Added

- **npx cache.** Packages npx installed to run them (`~/.npm/_npx`), one row
  per package with all its versions. `npm cache clean` leaves them alone, and
  each new release of a tool run with npx adds another folder. Packages a
  running program uses (MCP servers often run this way) and ones installed in
  the last 7 days are left out.

### Changed

- Rebuildable items you tick yourself are cleaned even if they changed in the
  last 7 days. A build folder last written a few days ago was skipped on every
  Clean Up, with a hint about `--force`, a CLI flag the app doesn't have.
  Preselected items and your own files still wait the 7 days, and a skipped
  item now says when it can go. In the CLI, items named with `--select` or
  `--add`, and `smd hibernate`'s, count as ticked.
- Nothing a running program uses is deleted: Clean Up checks the running
  programs' command lines right before each item and skips it if one names
  it, naming the program and its PID.
- The uv cache is skipped at once, naming the process, while a uv runs: a
  long-running `uv run` holds the cache lock, and `uv cache prune` waited 5
  minutes for it on every Clean Up and then failed.
- Render frames match a video only if it has the same number of frames, give
  or take a few (it was within 3%), and isn't inside another project or next
  to another frame folder. A frames folder on a test disk was matched to an
  unrelated video in another repo and preselected. When two videos tie (a
  voice-only and a mixed version), the newest is named.

## [0.4.0] - 2026-11-05

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. The index format is unchanged, so upgrading needs no rescan.

### Added

- **External disks.** Each connected disk (USB or Thunderbolt drive, SD card,
  writable disk image) gets a row in the sidebar and its own page: projects
  and render frames on it, a map, and a Clean Up that works on that disk and
  measures the space freed there. Disks are scanned when plugged in, on Rescan
  and after Clean Up, not followed live; the last scan is shown meanwhile.
  Without Full Disk Access a disk is scanned only when you click Scan.
- `smd things /Volumes/<name>` and `smd reclaim /Volumes/<name>` for external
  disks. `smd things` lists connected disks at the end.

### Changed

- The toolbar's Rescan (⌘R) rescans the disk on screen.
- A disk's own root folder can never be deleted.
- bun's global packages folder (`bun/install/global`) is never treated as a
  project, wherever it lives.

## [0.3.1] - 2026-11-05

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. The index format is unchanged, so upgrading needs no rescan.

### Fixed

- Tools that are Node scripts (npm, Yarn, pnpm) failed in the app with
  `env: node: No such file or directory`: cleaning the npm cache never worked,
  so it kept coming back, and the pnpm store was never found. An app opened
  from Finder only has `/usr/bin:/bin` on its PATH; commands now also get the
  tool's own folder and the usual Homebrew and user locations.
- The result sheet showed a green check even when items failed. Failures are
  now marked in orange and listed apart from skipped items.

## [0.3.0] - 2026-11-05

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized. The index format is unchanged, so upgrading needs no rescan.

### Added

- **Demo mode.** `--demo` shows made-up projects, caches and models without
  reading or writing the disk; Clean Up only pretends. The screenshots in the
  docs come from it (`scripts/doc-screenshots.sh`).
- Documentation for a long-lived open-source project, in English and Chinese:
  README with a usage introduction, user guide, architecture overview,
  contributing guide, release process, security policy, code of conduct, and
  issue and pull request templates, with screenshots in both languages.
- MIT license.
- Releases include a signed, notarized `.dmg`: open it and drag the app into
  Applications. Added to 0.2.0 as well.

## [0.2.0] - 2026-11-04

Requires macOS 26 (Apple silicon or Intel). Signed with a Developer ID and
notarized.

### Added

- **Live updates.** After the first scan, the index follows the disk through
  FSEvents: a changed folder is re-read on its own, new folders are scanned,
  removed ones drop out. A 2 GB download shows up within a few seconds.
- Opening the app, or running `smd`, replays only what changed while it was
  closed instead of rescanning. On a five-million-file disk: 0.3 s instead of
  about 50 s.
- Busy folders (browser caches, logs) are re-read at most every few seconds;
  huge ones (a Photos library, 100k-file caches) are refreshed in the
  background every few minutes.
- Numbers update right away; recognition reruns in the background when enough
  has changed. Checkbox choices survive refreshes.
- **App icon**: a tapered spiral in the five category colors, built with Icon
  Composer (Liquid Glass, light and dark).
- **Privacy**: without Full Disk Access, folders macOS asks about one by one
  (Desktop, Documents, Downloads, iCloud Drive, other apps' data, external
  volumes) are left alone instead of raising dialogs. The overview says so and
  links to System Settings.

### Changed

- Project recognition runs git checks only for artifacts big enough to list,
  in parallel (12 s → under 1 s on a large disk).

### Fixed

- The app starts working even when it launches without its main window (menu
  bar only).
- The whole-disk map stays valid while the disk changes.

### Upgrade note

The index format changed, so the first launch of 0.2.0 does one full scan.

## [0.1.0] - 2026-11-04

First release. Requires macOS 26 (Apple silicon or Intel). Signed with a
Developer ID and notarized.

### Added

- **Overview**: free space, a capacity bar split by kind (projects, render
  frames, dev caches, models, app data, your files, apps, system), and how
  much can safely be freed.
- **Reclaim lists**: forgotten projects (dependencies and build output; source
  and git untouched, restore command recorded), render frames whose final
  video exists, dev caches cleaned by each tool's own command, local models,
  and app data with in-app cleanup instructions.
- **Clone-aware numbers**: a `.venv` cloned from the uv cache frees nothing
  unless both go, and the app says so.
- Whole-disk treemap colored by kind, a daily growth timeline, and a menu bar
  item with free space.
- Chinese and English, following the system language.
- **`smd`** command line with the same engine and index: `smd things`,
  `smd reclaim` (dry run by default), `smd hibernate`, `smd wake`,
  `smd journal`.

[Unreleased]: https://github.com/kadaliao/suck-my-disk/compare/v0.10.2...HEAD
[0.10.2]: https://github.com/kadaliao/suck-my-disk/compare/v0.10.1...v0.10.2
[0.10.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.9.1...v0.10.0
[0.9.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.7.1...v0.8.0
[0.7.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.6.4...v0.7.0
[0.6.4]: https://github.com/kadaliao/suck-my-disk/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/kadaliao/suck-my-disk/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/kadaliao/suck-my-disk/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.5.4...v0.6.0
[0.5.4]: https://github.com/kadaliao/suck-my-disk/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/kadaliao/suck-my-disk/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/kadaliao/suck-my-disk/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/kadaliao/suck-my-disk/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/kadaliao/suck-my-disk/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/kadaliao/suck-my-disk/releases/tag/v0.1.0
