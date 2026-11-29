import DiskIndex
import Insights
import Foundation

public enum ThingKind: String, Codable, Sendable, CaseIterable {
    // New kinds go at the end: `smd things` numbers items in report order.
    case project, media, devCache, model, app, appData, system, largeFile, browser

    public var title: String {
        switch self {
        case .project: return L("项目", "Projects")
        case .media: return L("作品", "Media")
        case .devCache: return L("开发缓存", "Dev caches")
        case .model: return L("模型", "Models")
        case .app: return L("应用", "Apps")
        case .appData: return L("应用数据", "App data")
        case .system: return L("系统", "System")
        case .largeFile: return L("大文件", "Large files")
        case .browser: return L("浏览器", "Browsers")
        }
    }
}

/// How an item may be reclaimed, from safest to most personal.
public enum Tier: Int, Codable, Sendable, Comparable {
    case lossless = 0     // nothing is lost (clone merge)
    case regenerable = 1  // can be rebuilt / re-downloaded
    case yours = 2        // your own files: goes to the Trash
    case guide = 3        // we only explain how to clean it
    case erase = 4        // records erased for privacy (browser history, cookies): gone for good

    /// Order from safest to most personal; `guide` stays last (raw values are what reports store).
    var rank: Int {
        switch self {
        case .lossless: return 0
        case .regenerable: return 1
        case .yours: return 2
        case .erase: return 3
        case .guide: return 4
        }
    }

    public static func < (a: Tier, b: Tier) -> Bool { a.rank < b.rank }

    public var title: String {
        switch self {
        case .lossless: return L("无损", "lossless")
        case .regenerable: return L("可再生", "regenerable")
        case .yours: return L("你的文件", "yours")
        case .erase: return L("永久清除", "erased")
        case .guide: return L("仅指引", "guide only")
        }
    }
}

/// What a `.command` (or a plain delete) will clear, when another tool decides where that
/// is. The executor asks the tool again right before running it, so a list that went stale
/// cannot clear a folder the person never saw; a cache the tool has since moved to is left
/// alone.
///
/// `real` is the canonical path (symlinks resolved) that was verified when the plan was
/// made. Comparing it with the canonical path now catches a parent folder that was turned
/// into a symlink after the preview, which comparing the two spellings alone would miss.
/// `folder` is that directory's device and inode: a different folder put at the same path
/// after the preview has the same spelling and real path, but not the same identity.
public enum CommandTarget: Codable, Sendable, Equatable {
    /// `bun pm cache` from `project` must still name `path`, whose real path was `real`.
    case bunCache(project: String, path: String, real: String?, folder: FolderID? = nil)
    /// No bun to run: the folder itself is deleted. It must still be that directory, and
    /// bun must still be missing.
    case bunCacheDelete(path: String, real: String?, folder: FolderID? = nil)

    /// The folder the command would clear now, asked the same way the recognizer asked.
    public func current(env: [String: String] = [:],
                        resolver: ((String, [String: String]) -> String?)? = nil) -> String? {
        switch self {
        case .bunCache(let project, _, _, _):
            return (resolver ?? { p, e in DevCacheRecognizer.bunCacheDir(project: p, env: e) })(project, env)
        case .bunCacheDelete:
            return nil
        }
    }

    /// The canonical path of a path now, for the plan to be compared against.
    public static func canonical(_ path: String) -> String {
        URL(fileURLWithPath: path).resolvingSymlinksInPath().path
    }

    /// Still a folder, not a file that took its place after the preview.
    public static func isDirectory(_ path: String) -> Bool {
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
    }

    /// The folder the action must still clear before it runs.
    public var path: String {
        switch self {
        case .bunCache(_, let path, _, _): return path
        case .bunCacheDelete(let path, _, _): return path
        }
    }

    /// Why the action must not run now, or nil when it still clears the planned folder.
    /// `installed` says whether a tool can be run now; it decides whether the no-bun delete
    /// is still the right action.
    public func mismatch(env: [String: String] = [:],
                         resolver: ((String, [String: String]) -> String?)? = nil,
                         installed: ((String) -> Bool)? = nil) -> String? {
        switch self {
        case .bunCache(let project, let path, let real, let folder):
            let manifest = project + "/package.json"
            guard FileManager.default.fileExists(atPath: manifest) else {
                return L("准备用的项目 \(Fmt.home(project)) 不见了，没有清理",
                         "the project it would run in (\(Fmt.home(project))) is gone; nothing was removed")
            }
            guard let planned = real else {
                return L("这份列表记不得当初确认的目标，重新扫描后再清理",
                         "this list doesn't record the folder it verified; scan again before cleaning")
            }
            guard Self.isDirectory(path) else {
                return L("\(Fmt.home(path)) 不是一个目录（或已不存在），没有清理",
                         "\(Fmt.home(path)) is not a folder (or is gone); nothing was removed")
            }
            guard let now = current(env: env, resolver: resolver) else {
                return L("没法确认 bun 现在会清哪个目录，没有清理",
                         "can't tell which folder bun would clear now; nothing was removed")
            }
            let nowReal = Self.canonical(now)
            guard nowReal == planned else {
                return L("bun 现在清的是 \(Fmt.home(now))，不是 \(Fmt.home(path))，没有清理",
                         "bun now clears \(Fmt.home(now)), not \(Fmt.home(path)); nothing was removed")
            }
            // The listed folder itself may have been moved or turned into a symlink since.
            guard Self.canonical(path) == planned else {
                return L("列出的目录 \(Fmt.home(path)) 已经被改到别处（符号链接或移动过），没有清理",
                         "the listed folder (\(Fmt.home(path))) has been moved or turned into a symlink; nothing was removed")
            }
            if let why = Self.replaced(path, folder, done: L("没有清理", "nothing was removed")) { return why }
            return nil
        case .bunCacheDelete(let path, let real, let folder):
            guard let planned = real else {
                return L("这份列表记不得当初确认的目标，重新扫描后再清理",
                         "this list doesn't record the folder it verified; scan again before cleaning")
            }
            // The plan deletes the folder only because bun was missing. If bun can run now
            // (installed since, or this run sees another PATH), its own command is the right
            // way, and that needs a fresh scan to verify where it clears.
            if (installed ?? { Shell.which($0) != nil })("bun") {
                return L("bun 现在可以用了，应该用它自己的命令清理，重新扫描后再清理",
                         "bun is available now, so its own command should clear the cache; scan again before cleaning")
            }
            // Refuse anything that is no longer that directory: a symlink, a plain file, or
            // a folder reached through a parent that was redirected since the preview.
            if let values = try? URL(fileURLWithPath: path).resourceValues(forKeys: [.isSymbolicLinkKey]),
               values.isSymbolicLink == true {
                return L("\(Fmt.home(path)) 现在是符号链接，没有删除",
                         "\(Fmt.home(path)) is a symlink now; nothing was deleted")
            }
            guard Self.isDirectory(path) else {
                return L("\(Fmt.home(path)) 不是一个目录（或已不存在），没有删除",
                         "\(Fmt.home(path)) is not a folder (or is gone); nothing was deleted")
            }
            guard Self.canonical(path) == planned else {
                return L("列出的目录 \(Fmt.home(path)) 已经被改到别处（符号链接或移动过），没有删除",
                         "the listed folder (\(Fmt.home(path))) has been moved or turned into a symlink; nothing was deleted")
            }
            if let why = Self.replaced(path, folder, done: L("没有删除", "nothing was deleted")) { return why }
            return nil
        }
    }

    /// Why `path` is no longer the directory the plan verified, or nil when it still is.
    /// A plan without that identity predates the check and asks for a fresh scan.
    static func replaced(_ path: String, _ folder: FolderID?, done: String) -> String? {
        guard let folder else {
            return L("这份列表记不得当初确认的目录，重新扫描后再清理",
                     "this list doesn't record which folder it verified; scan again before cleaning")
        }
        guard FolderID.of(path) == folder else {
            return L("\(Fmt.home(path)) 已经换成了另一个目录，\(done)",
                     "\(Fmt.home(path)) has been replaced by another folder; \(done)")
        }
        return nil
    }
}

/// A directory's identity on disk: the device it is on and its inode. Two folders at the
/// same path at different times have different identities.
public struct FolderID: Codable, Sendable, Equatable {
    public let device: UInt64
    public let inode: UInt64

    public init(device: UInt64, inode: UInt64) {
        self.device = device
        self.inode = inode
    }

    /// The identity of the directory at `path` (symlinks followed), or nil when it is not one.
    public static func of(_ path: String) -> FolderID? {
        var st = stat()
        guard stat(path, &st) == 0, (st.st_mode & S_IFMT) == S_IFDIR else { return nil }
        return FolderID(device: UInt64(UInt32(bitPattern: st.st_dev)), inode: UInt64(st.st_ino))
    }
}

public enum ReclaimAction: Codable, Sendable, Equatable {
    case delete(path: String)          // removed directly (regenerable)
    case deleteAll(paths: [String])    // several small regenerable dirs
    case trash(path: String)           // moved to the Trash
    case command(argv: [String], cwd: String?)
    /// Runs DELETE / UPDATE statements on another program's SQLite database (a browser's
    /// history), in one transaction, then compacts it. Statements on tables that don't exist
    /// are skipped. Never preselected.
    case erase(db: String, sql: [String])
    indirect case compound(actions: [ReclaimAction])
    case none

    /// Paths it removes (deletes or moves to the Trash). An erased database is not removed.
    public var paths: [String] {
        switch self {
        case .delete(let p), .trash(let p): return [p]
        case .deleteAll(let ps): return ps
        case .compound(let acts): return acts.flatMap(\.paths)
        case .command, .erase, .none: return []
        }
    }

    /// Databases it erases records from.
    public var databases: [String] {
        switch self {
        case .erase(let db, _): return [db]
        case .compound(let acts): return acts.flatMap(\.databases)
        default: return []
        }
    }

    /// Everything it removes goes to the Trash: an app being uninstalled, your own files.
    public var isTrashOnly: Bool {
        switch self {
        case .trash: return true
        case .compound(let acts): return !acts.isEmpty && acts.allSatisfy(\.isTrashOnly)
        default: return false
        }
    }
}

public struct ReclaimItem: Codable, Sendable, Identifiable {
    public var id: String
    public var label: String
    public var path: String?
    public var bytes: UInt64           // occupied
    public var estimate: UInt64        // what we expect to free (may be lower)
    public var estimateIsLowerBound = false
    public var tier: Tier
    public var action: ReclaimAction
    public var restore: String?
    public var reason: String
    public var preselected: Bool
    public var warnings: [String] = []
    /// Items this one already includes; selecting it makes them redundant.
    public var covers: [String] = []
    /// The installed app (its bundle path) this item belongs to. Clean Up skips the item while
    /// that app is open; uninstalling stops what it left running in the background.
    public var app: String?
    /// How many records an `.erase` item clears (history entries, cookies), when known.
    /// Shown instead of a size: erasing records frees next to nothing.
    public var records: Int?
    /// What a `.command` will clear, when another tool decides where that is. The executor
    /// asks the tool again right before running it, because the list can be minutes old.
    public var target: CommandTarget?

    public init(id: String, label: String, path: String?, bytes: UInt64, estimate: UInt64? = nil,
                tier: Tier, action: ReclaimAction, restore: String? = nil, reason: String,
                preselected: Bool, warnings: [String] = [], app: String? = nil, records: Int? = nil,
                target: CommandTarget? = nil) {
        self.id = id
        self.label = label
        self.path = path
        self.bytes = bytes
        self.estimate = estimate ?? bytes
        self.tier = tier
        self.action = action
        self.restore = restore
        self.reason = reason
        self.preselected = preselected
        self.warnings = warnings
        self.app = app
        self.records = records
        self.target = target
    }
}

public struct Thing: Codable, Sendable, Identifiable {
    public var id: String
    public var kind: ThingKind
    public var title: String
    public var path: String?
    public var bytes: UInt64
    public var lastActive: Date?
    public var activitySource: String?
    public var detail: String?
    public var items: [ReclaimItem]

    /// Best case for this thing: items another item already includes are not added twice.
    public var reclaimable: UInt64 {
        let covered = Set(items.flatMap(\.covers))
        return items.filter { $0.tier < .guide && !covered.contains($0.id) }.reduce(0) { $0 + $1.estimate }
    }
    public var preselectedBytes: UInt64 { items.filter(\.preselected).reduce(0) { $0 + $1.estimate } }

    public init(id: String, kind: ThingKind, title: String, path: String?, bytes: UInt64,
                lastActive: Date? = nil, activitySource: String? = nil, detail: String? = nil,
                items: [ReclaimItem] = []) {
        self.id = id
        self.kind = kind
        self.title = title
        self.path = path
        self.bytes = bytes
        self.lastActive = lastActive
        self.activitySource = activitySource
        self.detail = detail
        self.items = items
    }
}

/// Everything recognizers need, shared across them.
public struct RecognizeContext: @unchecked Sendable {
    public let tree: ScanTree
    public let activity: ActivityIndex
    public let now: Date
    public let sleepAfterDays: Int
    public let home: String
    /// Look everywhere in the tree, not just the home folder: external disks, and test fixtures.
    public var allowAnyPath = false
    /// Folders recognizers must not read files in (user-visible paths): see `Privacy`.
    public var offLimits: [String] = []

    public func isOffLimits(_ path: String) -> Bool { Privacy.isInside(path, offLimits) }

    public init(tree: ScanTree, activity: ActivityIndex, now: Date = Date(), sleepAfterDays: Int = 30,
                home: String = NSHomeDirectory()) {
        self.tree = tree
        self.activity = activity
        self.now = now
        self.sleepAfterDays = sleepAfterDays
        self.home = home
    }

    public func size(_ path: String) -> UInt64 {
        tree.find(path).map { tree.size($0) } ?? 0
    }

    public func daysSince(_ d: Date?) -> Int? {
        d.map { Int(now.timeIntervalSince($0) / 86400) }
    }
}
