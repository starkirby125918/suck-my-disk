import Darwin
import DiskIndex
import Foundation
import Privileged
import Recognizers

/// Carries out reclaim items one by one, re-checking every safety rule right
/// before acting, and records what really happened in the journal.
public final class Executor {
    public struct Outcome: Sendable {
        public var item: ReclaimItem
        public var status: Status
        public var freed: Int64
        public var message: String
    }

    /// `stopped`: the run was stopped while this item was being done, so part of it may be left.
    public enum Status: String, Sendable { case done, skipped, failed, stopped }

    public typealias ConfirmForceQuit = (_ item: ReclaimItem, _ executable: String, _ pid: Int32) -> Bool
    private let confirmForceQuit: ConfirmForceQuit?
    private struct InUse: Error {
        let program: Guards.Program
        let reason: String
    }

    let store: Store?
    let log: (String) -> Void
    /// Told when a step waits for the person (Finder asking for a password); nil sends it to `log`.
    let note: ((String) -> Void)?
    /// Asked before every step and while a command runs: true stops the run there.
    let isCancelled: () -> Bool
    /// Moves an app that belongs to the system to the Trash without asking for a password,
    /// stopping first what it left running as root (the app's helper); returns nil when it
    /// did, or why it couldn't. Nil: there is none.
    let elevate: ((String) -> String?)?
    /// Where the person's launchd agents are kept: theirs, and the ones for every user.
    let agentFolders: [String]
    /// Environment for `.command` actions and for asking a tool where its cache is now.
    /// Empty inherits the app's own, which is what it identified with.
    let commandEnv: [String: String]
    /// Asks a tool where it would clean from a project. Tests inject a fixture tool so a
    /// broken guard cannot reach the host's cache.
    let commandResolver: (String, [String: String]) -> String?
    /// Whether a tool can be run now. A plan that deletes a cache because its tool was
    /// missing must not run once the tool is there. Tests inject the answer.
    let toolInstalled: (String) -> Bool
    /// Runs a `.command`. Tests inject a recorder and assert it is never called.
    let commandRunner: ([String], String?, [String: String], @escaping () -> Bool) -> ShellResult
    /// Apps of the current item that only the helper can move: something of theirs runs as root.
    private var rootOnly: Set<String> = []
    /// Things worth keeping in the journal about the current item, whatever its outcome.
    private var remarks: [String] = []
    /// Rows the current item's `.erase` actions removed.
    private var erased = 0
    /// The current item was cut short by `isCancelled`, after `finished` of its steps.
    private var stopped = false
    private var finished = 0

    /// Whatever is handed over is cleaned unless a safety rule says no. How recently an item
    /// changed is not one of them: that only decides what the recognizers tick by default.
    public init(store: Store?,
                log: @escaping (String) -> Void = { print($0) },
                note: ((String) -> Void)? = nil,
                isCancelled: @escaping () -> Bool = { false },
                elevate: ((String) -> String?)? = nil,
                confirmForceQuit: ConfirmForceQuit? = nil,
                agentFolders: [String] = [NSHomeDirectory() + "/Library/LaunchAgents", "/Library/LaunchAgents"],
                commandEnv: [String: String] = [:],
                commandResolver: ((String, [String: String]) -> String?)? = nil,
                commandRunner: (([String], String?, [String: String], @escaping () -> Bool) -> ShellResult)? = nil,
                toolInstalled: ((String) -> Bool)? = nil) {
        self.store = store
        self.toolInstalled = toolInstalled ?? { Shell.which($0) != nil }
        self.commandEnv = commandEnv
        self.commandResolver = commandResolver ?? { project, env in
            DevCacheRecognizer.bunCacheDir(project: project, env: env)
        }
        self.commandRunner = commandRunner ?? { argv, cwd, env, cancel in
            Shell.run(argv, cwd: cwd, timeout: 3600, stream: true, env: env, isCancelled: cancel)
        }
        self.agentFolders = agentFolders
        self.log = log
        self.note = note
        self.isCancelled = isCancelled
        self.elevate = elevate
        self.confirmForceQuit = confirmForceQuit
    }

    /// Items whose turn hadn't come when the run was stopped have no outcome.
    public func run(_ items: [ReclaimItem]) -> [Outcome] {
        var out: [Outcome] = []
        for item in items {
            if isCancelled() { break }
            out.append(runOne(item))
        }
        return out
    }

    /// Paths an action would remove.
    public static func paths(_ a: ReclaimAction) -> [String] { a.paths }

    /// Commands an action would run.
    static func commands(_ a: ReclaimAction) -> [[String]] {
        switch a {
        case .command(let argv, _): return [argv]
        case .compound(let acts): return acts.flatMap(commands)
        default: return []
        }
    }

    /// bun's cache cleanup command. It only runs with a `target` that records the folder
    /// verified at planning time, because bun decides that folder from the environment.
    static func bunCleanup(_ a: ReclaimAction) -> Bool {
        commands(a).contains { argv in
            guard let first = argv.first else { return false }
            return (first as NSString).lastPathComponent == "bun"
                && Array(argv.dropFirst().prefix(3)) == ["pm", "cache", "rm"]
        }
    }

    /// Tools whose cache commands wait for every running copy to exit:
    /// `uv cache prune` sits on the cache lock for up to 5 minutes, then fails.
    static let lockingTools: Set<String> = ["uv", "uvx"]

    /// A running copy of the tool `argv` runs, if that tool waits for its other copies.
    static func busy(_ argv: [String], programs: [Guards.Program]) -> Guards.Program? {
        guard let tool = argv.first.map({ ($0 as NSString).lastPathComponent }), lockingTools.contains(tool) else { return nil }
        return programs.first { lockingTools.contains($0.name) }
    }

    private func check(_ path: String) -> String? {
        if Guards.isDenied(path) { return L("受保护的位置", "protected location") }
        var st = stat()
        guard lstat(path, &st) == 0 else { return L("已经不存在", "no longer exists") }
        if (st.st_mode & S_IFMT) == S_IFLNK { return L("是符号链接", "is a symlink") }
        if st.st_flags & UInt32(SF_RESTRICTED) != 0 { return L("受 macOS 系统完整性保护", "protected by System Integrity Protection") }
        if Guards.hasTrackedFiles(path) { return L("里面有 git 跟踪的文件", "contains git-tracked files") }
        return nil
    }

    /// A database whose records an item erases: it stays, so only where it is and who names it matter.
    private func check(database path: String) -> String? {
        if Guards.isDenied(path) { return L("受保护的位置", "protected location") }
        var st = stat()
        guard lstat(path, &st) == 0 else { return L("已经不存在", "no longer exists") }
        if (st.st_mode & S_IFMT) != S_IFREG { return L("不是普通文件", "is not a regular file") }
        return nil
    }

    static func exists(_ p: String) -> Bool {
        var st = stat()
        return lstat(p, &st) == 0
    }

    /// An app's caches and data folders come and go while it runs (window state, logs), so the
    /// ones gone since the scan are dropped instead of failing the whole item. `keep` (the app
    /// itself) stays, so a missing app is still reported.
    static func existing(_ a: ReclaimAction, keep: String?) -> ReclaimAction {
        switch a {
        case .deleteAll(let ps): return .deleteAll(paths: ps.filter { $0 == keep || exists($0) })
        case .compound(let acts):
            return .compound(actions: acts.compactMap { x in
                switch x {
                case .trash(let p), .delete(let p): return p == keep || exists(p) ? x : nil
                default: return existing(x, keep: keep)
                }
            })
        default: return a
        }
    }

    private func runOne(_ item: ReclaimItem) -> Outcome {
        var asked: Set<Int32> = []
        while !isCancelled() {
            do { return try checkedRun(item) }
            catch {
                let program = error.program
                guard let confirmForceQuit, asked.insert(program.pid).inserted,
                      var target = BlockingProcess(program) else {
                    return finish(item, .skipped, 0, error.reason, before: 0, after: 0)
                }
                guard !isCancelled() else { break }
                let approved = confirmForceQuit(item, target.executable, program.pid)
                guard !isCancelled() else { break }
                guard approved else {
                    return finish(item, .skipped, 0, error.reason, before: 0, after: 0)
                }
                // A program can release a file, exit or be replaced while the dialog is open.
                guard let current = Guards.runningPrograms() else {
                    return finish(item, .skipped, 0, error.reason, before: 0, after: 0)
                }
                if current.contains(where: { $0.pid == program.pid && $0.uid == program.uid && $0.command == program.command }) {
                    guard !isCancelled() else { break }
                    guard target.forceQuit(isCancelled: isCancelled) else {
                        if isCancelled() { break }
                        return finish(item, .skipped, 0,
                                      L("无法退出 PID \(program.pid)", "Could not quit PID \(program.pid)"), before: 0, after: 0)
                    }
                }
                // Rebuild the plan for this item and repeat every guard before acting.
            }
        }
        return finish(item, .stopped, 0, L("已停止", "Stopped"), before: 0, after: 0)
    }

    private func checkedRun(_ original: ReclaimItem) throws(InUse) -> Outcome {
        var item = original
        if item.app != nil { item.action = Self.existing(item.action, keep: item.path) }
        let paths = Self.paths(item.action), argvs = Self.commands(item.action), dbs = item.action.databases
        let acts = !paths.isEmpty || !argvs.isEmpty || !dbs.isEmpty
        // The list is older than the disk: an app removed meanwhile is reported, not half cleaned.
        if let app = item.app, !Self.exists(app) || !acts {
            return finish(item, .skipped, 0, L("\(Fmt.home(app)) 已经不在了", "\(Fmt.home(app)) is no longer there"), before: 0, after: 0)
        }
        for p in paths {
            if let why = check(p) {
                return finish(item, .skipped, 0, "\(Fmt.home(p)): \(why)", before: 0, after: 0)
            }
        }
        for db in dbs {
            if let why = check(database: db) {
                return finish(item, .skipped, 0, "\(Fmt.home(db)): \(why)", before: 0, after: 0)
            }
        }
        // Plans saved before `target` existed still carry bun's cleanup command with no
        // record of the folder it verified: run a fresh scan instead of guessing.
        if item.target == nil, item.id == "cache:bun" || Self.bunCleanup(item.action) {
            return finish(item, .skipped, 0,
                          L("这份列表是旧版本生成的，没法再确认 bun 会清哪个目录，重新扫描后再清理",
                            "this list predates the check for where bun clears; scan again before cleaning"),
                          before: 0, after: 0)
        }
        guard var programs = acts ? Guards.runningPrograms() : [] else {
            return finish(item, .skipped, 0, L("没法确认有没有程序在用", "Can't tell whether a program is using it"), before: 0, after: 0)
        }
        /// The app whose background programs this item stops before it goes.
        var stopping: String?
        rootOnly = []
        if let app = item.app {
            let name = ((app as NSString).lastPathComponent as NSString).deletingPathExtension
            let mine = Guards.programs(inApp: app, in: programs)
            if let p = Guards.mainProgram(ofApp: app, in: mine) {
                throw InUse(program: p, reason: L("\(name) 正在运行（\(p.summary)，PID \(p.pid)），先退出它",
                                                  "\(name) is running (\(p.summary), PID \(p.pid)); quit it first"))
            }
            // The app is closed, but something of it still runs: a daemon, an agent, a helper.
            // Nobody can quit those by hand, so uninstalling stops them. Its caches alone don't.
            if let p = mine.first {
                guard paths.contains(app) else {
                    throw InUse(program: p, reason: L("\(name) 的后台程序还在运行（\(p.summary)，PID \(p.pid)），它在用的缓存不动",
                                                      "A background program of \(name) is still running (\(p.summary), PID \(p.pid))"))
                }
                // Somebody else's (root's daemon) takes the helper to stop.
                if let r = mine.first(where: { $0.uid != getuid() }) {
                    guard elevate != nil else {
                        return finish(item, .skipped, 0,
                                      L("\(name) 有后台服务以管理员权限在运行（\(r.summary)，PID \(r.pid)），要先停掉它才能卸载：在 SuckMyDisk 的设置里打开「卸载系统应用时不用输密码」，再试一次",
                                        "\(name) has a background service running with administrator rights (\(r.summary), PID \(r.pid)) that must be stopped first: turn on “Uninstall system apps without a password” in SuckMyDisk's Settings and try again"),
                                      before: 0, after: 0)
                    }
                    rootOnly.insert(app)
                }
                stopping = app
                let pids = Set(mine.map(\.pid))
                programs = programs.filter { !pids.contains($0.pid) }
            }
        }
        for path in paths + dbs {
            if let p = Guards.program(using: path, in: programs) {
                let reason = L("\(p.summary)（PID \(p.pid)）正在用", "in use by \(p.summary) (PID \(p.pid))")
                throw InUse(program: p, reason: "\(Fmt.home(path)): \(reason)")
            }
        }
        for argv in argvs {
            if let p = Self.busy(argv, programs: programs) {
                throw InUse(program: p, reason: L("\(p.summary)（PID \(p.pid)）还在运行，\(argv[0]) 要等它退出才能清缓存",
                                                  "\(p.summary) (PID \(p.pid)) is still running; \(argv[0]) can't clean its cache until it exits"))
            }
        }
        // A command that clears a folder the tool locates: ask the tool again now, and run the
        // same guards on the folder it names, not only on the one the plan was built from.
        if let target = item.target {
            if let why = target.mismatch(env: commandEnv, resolver: commandResolver, installed: toolInstalled) {
                return finish(item, .skipped, 0, why, before: 0, after: 0)
            }
            if let why = check(target.path) {
                return finish(item, .skipped, 0, "\(Fmt.home(target.path)): \(why)", before: 0, after: 0)
            }
            // The verified folder may be reached through a path with an alias in it: run the
            // guards on the canonical directory too, and look for a program using it there.
            let real = CommandTarget.canonical(target.path)
            if real != target.path, let why = check(real) {
                return finish(item, .skipped, 0, "\(Fmt.home(real)): \(why)", before: 0, after: 0)
            }
            let user = Guards.program(using: target.path, in: programs)
                ?? (real != target.path ? Guards.program(using: real, in: programs) : nil)
            if let p = user {
                throw InUse(program: p, reason: L("\(Fmt.home(target.path)): \(p.summary)（PID \(p.pid)）正在用",
                                                  "\(Fmt.home(target.path)): in use by \(p.summary) (PID \(p.pid))"))
            }
        }
        if let app = stopping {
            let name = ((app as NSString).lastPathComponent as NSString).deletingPathExtension
            let line = L("正在停掉 \(name) 的后台程序", "Stopping \(name)'s background programs")
            if let note { note(line) } else { log("  " + line) }
            let jobs = AppServices.jobs(of: app, daemons: [], agents: agentFolders)
            let left = AppServices.stop(app, jobs: jobs, user: getuid())
            // What is left is root's, and the helper's to stop; anything else wouldn't go.
            if left == nil || (left?.isEmpty == false && !rootOnly.contains(app)) {
                return finish(item, .skipped, 0,
                              L("\(name) 的后台程序停不掉\(left?.first.map { "（PID \($0)）" } ?? "")",
                                "couldn't stop \(name)'s background programs\(left?.first.map { " (PID \($0))" } ?? "")"),
                              before: 0, after: 0)
            }
        }
        var detail: [String] = []
        // Record what a venv contained before it goes, so it can be rebuilt faithfully.
        for p in Self.paths(item.action) where FileManager.default.fileExists(atPath: p + "/pyvenv.cfg") {
            detail.append(venvSnapshot(p))
        }
        // Measure the disk the item is on: it may be an external one.
        let disk = Self.paths(item.action).lazy.compactMap(ExternalVolumes.mountPoint).first ?? Firmlinks.dataRoot
        let before = VolumeInfo.freeBytes(disk)
        erased = 0
        stopped = false
        finished = 0
        remarks = []
        var error = perform(item.action)
        let after = VolumeInfo.freeBytes(disk)
        // Say so when part of the item already went: an app in the Trash with its data still in place.
        if stopped, finished > 0 {
            error = L("已停止，这一项只做了一部分（\(finished) 步）", "stopped; only part of this item was done (\(finished) steps)")
        }
        if erased > 0 { detail.append(L("清除了 \(erased) 条记录", "erased \(erased) records")) }
        if let error { detail.append(error) }
        detail += remarks
        return finish(item, error == nil ? .done : stopped ? .stopped : .failed, Int64(after) - Int64(before),
                      error ?? "", before: before, after: after, detail: detail.joined(separator: "\n"))
    }

    private func halt() -> String {
        stopped = true
        return L("已停止", "stopped")
    }

    /// One action, unless the run was stopped; counts the steps that went through.
    func perform(_ a: ReclaimAction) -> String? {
        if isCancelled() { return halt() }
        let error = step(a)
        switch a {
        case .delete, .trash, .command, .erase: if error == nil { finished += 1 }
        default: break
        }
        return error
    }

    private func step(_ a: ReclaimAction) -> String? {
        switch a {
        case .delete(let p):
            log("  rm  " + Fmt.home(p))
            let rc = removefile(p, nil, removefile_flags_t(REMOVEFILE_RECURSIVE))
            return rc == 0 ? nil : "removefile: \(String(cString: strerror(errno)))"
        case .deleteAll(let ps):
            for p in ps where FileManager.default.fileExists(atPath: p) {
                if let e = perform(.delete(path: p)) { return e }
            }
            return nil
        case .trash(let p):
            log("  trash  " + Fmt.home(p))
            // Something of it runs as root: only the helper can stop that, so only it moves the app.
            // Moved by anyone else, the service would keep running from the Trash.
            if rootOnly.contains(p), let elevate {
                log("  helper  " + Fmt.home(p))
                let why = elevate(p) ?? (Self.exists(p) ? "still there" : nil)
                guard let why else { return nil }
                if isCancelled() { return halt() }
                return L("卸载助手没能卸载它：\(why)", "the helper couldn't uninstall it: \(why)")
            }
            do {
                try FileManager.default.trashItem(at: URL(fileURLWithPath: p), resultingItemURL: nil)
                return nil
            } catch {
                // An app installed by the App Store or an installer belongs to root: Finder moves it,
                // asking for an administrator's password as when you drag it to the Trash.
                guard p.hasSuffix(".app") else { return "\(error.localizedDescription)" }
                // The helper moves it without a password. If it can't, Finder is still asked.
                if let elevate {
                    log("  helper  " + Fmt.home(p))
                    if let why = elevate(p) {
                        // A failed connection already names the helper.
                        let line = why.hasPrefix("helper:") ? why : "helper: " + why
                        log("  " + line)
                        remarks.append(line)
                    } else if !Self.exists(p) {
                        return nil
                    }
                    if isCancelled() { return halt() }
                }
                log("  finder  " + Fmt.home(p))
                let waiting = L("正在请访达把它移到废纸篓：访达可能会要管理员密码，或者先问要不要允许控制访达",
                                "Asking Finder to move it to the Trash: Finder may ask for an administrator password, or first for permission to control Finder")
                if let note { note(waiting) } else { log("  " + waiting) }
                // Two minutes to answer Finder: after that nobody is at the dialog.
                let r = Shell.run(["osascript", "-e", "on run argv", "-e",
                                   "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)",
                                   "-e", "end run", p], timeout: 120, isCancelled: isCancelled)
                if r.ok, !Self.exists(p) { return nil }
                if isCancelled() { return halt() }
                return L("\(error.localizedDescription)；交给访达也没成功，可以在访达里把它拖到废纸篓",
                         "\(error.localizedDescription); Finder couldn't move it either. Drag it to the Trash in Finder")
            }
        case .command(let argv, let cwd):
            log("  $ " + argv.joined(separator: " "))
            // If a uv starts after the check above, give up on its lock in 30 s rather than 5 minutes.
            var env = commandEnv
            if Self.lockingTools.contains((argv[0] as NSString).lastPathComponent) { env["UV_LOCK_TIMEOUT"] = "30" }
            let r = commandRunner(argv, cwd, env, isCancelled)
            if !r.ok, isCancelled() { return halt() }
            return r.ok ? nil : "exit \(r.status): \(r.stderr.suffix(400).trimmingCharacters(in: .whitespacesAndNewlines))"
        case .erase(let db, let sql):
            log("  erase  " + Fmt.home(db))
            do {
                erased += try ForeignDB.erase(db, statements: sql)
                return nil
            } catch let e as ForeignDB.Failure {
                return e.description
            } catch {
                return "\(error)"
            }
        case .compound(let acts):
            for x in acts { if let e = perform(x) { return e } }
            return nil
        case .none:
            return L("这一项只提供指引", "guide-only item")
        }
    }

    func venvSnapshot(_ venv: String) -> String {
        var out = "venv " + venv + "\n"
        if let cfg = try? String(contentsOfFile: venv + "/pyvenv.cfg", encoding: .utf8) { out += cfg }
        let py = venv + "/bin/python"
        var r = Shell.run(["uv", "pip", "freeze", "--python", py], timeout: 60)
        if !r.ok { r = Shell.run([py, "-m", "pip", "freeze"], timeout: 60) }
        if r.ok { out += "--- freeze\n" + r.stdout }
        return out
    }

    func finish(_ item: ReclaimItem, _ status: Status, _ freed: Int64, _ msg: String,
                before: UInt64, after: UInt64, detail: String = "") -> Outcome {
        let actionName: String
        var command: String?
        switch item.action {
        case .delete, .deleteAll: actionName = "delete"
        case .trash: actionName = "trash"
        case .erase: actionName = "erase"
        case .command(let argv, _): actionName = "command"; command = argv.joined(separator: " ")
        case .compound(let acts):
            actionName = item.app != nil && item.action.isTrashOnly ? "uninstall" : "compound"
            command = Self.commands(.compound(actions: acts)).map { $0.joined(separator: " ") }.first
        case .none: actionName = "none"
        }
        try? store?.run("""
            INSERT INTO journal(ts, action, item_id, path, command, estimated, free_before, free_after, restore, status, detail)
            VALUES(?,?,?,?,?,?,?,?,?,?,?)
            """, [.real(Date().timeIntervalSince1970), .text(actionName), .text(item.id), .text(item.path), .text(command),
                  .int(Int64(item.estimate)), .int(Int64(before)), .int(Int64(after)), .text(item.restore),
                  .text(status.rawValue), .text(detail.isEmpty ? msg : detail)])
        return Outcome(item: item, status: status, freed: freed, message: msg)
    }
}
