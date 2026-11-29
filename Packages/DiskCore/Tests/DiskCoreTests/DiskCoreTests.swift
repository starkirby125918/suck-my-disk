import AVFoundation
import CFastScan
import CoreGraphics
import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers
@testable import DiskIndex
@testable import Insights
@testable import Recognizers
@testable import Reclaim

/// A scratch folder on the data volume (APFS, so clones work).
final class Fixture {
    let root: String
    init(_ name: String = #function) throws {
        let base = NSTemporaryDirectory() + "smd-tests/" + UUID().uuidString.prefix(8)
        root = base + "/" + name.filter { $0.isLetter || $0.isNumber }
        try FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
    }
    deinit { try? FileManager.default.removeItem(atPath: (root as NSString).deletingLastPathComponent) }

    func path(_ rel: String) -> String { root + "/" + rel }

    @discardableResult
    func file(_ rel: String, mb: Int = 0, text: String? = nil) throws -> String {
        let p = path(rel)
        try FileManager.default.createDirectory(atPath: (p as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        if let text {
            try text.write(toFile: p, atomically: true, encoding: .utf8)
        } else {
            var bytes = [UInt8](repeating: 0, count: max(1, mb) << 20)
            for i in stride(from: 0, to: bytes.count, by: 4096) { bytes[i] = UInt8.random(in: 1...255) }
            FileManager.default.createFile(atPath: p, contents: Data(bytes))
        }
        return p
    }

    func clone(_ src: String, _ dst: String) throws {
        let d = path(dst)
        try FileManager.default.createDirectory(atPath: (d as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        #expect(clonefile(path(src), d, 0) == 0)
    }

    func hardlink(_ src: String, _ dst: String) throws {
        let d = path(dst)
        try FileManager.default.createDirectory(atPath: (d as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        #expect(link(path(src), d) == 0)
    }

    /// Makes everything look untouched for `days`.
    func age(days: Int) {
        let date = Date().addingTimeInterval(-Double(days) * 86400)
        let e = FileManager.default.enumerator(atPath: root)
        var all = [root]
        while let rel = e?.nextObject() as? String { all.append(root + "/" + rel) }
        for p in all.reversed() { try? FileManager.default.setAttributes([.modificationDate: date], ofItemAtPath: p) }
    }

    func scan() -> ScanTree { ScanTree.scan(roots: [root])! }

    func png(_ rel: String, width: Int = 64, height: Int = 36, cameraMake: String? = nil) throws {
        let p = path(rel)
        try FileManager.default.createDirectory(atPath: (p as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        ctx.setFillColor(red: .random(in: 0...1), green: 0.5, blue: 0.5, alpha: 1)
        ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
        let type = cameraMake == nil ? UTType.png : UTType.jpeg
        let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: p) as CFURL, type.identifier as CFString, 1, nil)!
        var props: [CFString: Any] = [:]
        if let cameraMake { props[kCGImagePropertyTIFFDictionary] = [kCGImagePropertyTIFFMake: cameraMake] }
        CGImageDestinationAddImage(dest, ctx.makeImage()!, props as CFDictionary)
        #expect(CGImageDestinationFinalize(dest))
    }

    /// `count` numbered PNG frames of 170 KB each, so 300 of them pass the 50 MB bar.
    func frames(_ dir: String, count: Int) throws {
        let ctx = CGContext(data: nil, width: 320, height: 180, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        let px = ctx.data!.assumingMemoryBound(to: UInt8.self)
        for i in 0..<(ctx.bytesPerRow * 180) { px[i] = .random(in: 0...255) }   // noise doesn't compress
        let png = NSMutableData()
        let dest = CGImageDestinationCreateWithData(png, UTType.png.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
        #expect(CGImageDestinationFinalize(dest))
        try FileManager.default.createDirectory(atPath: path(dir), withIntermediateDirectories: true)
        for i in 0..<count { FileManager.default.createFile(atPath: path(dir + String(format: "/%05d.png", i)), contents: png as Data) }
    }

    /// An H.264 video with exactly `frames` frames at `fps`.
    func video(_ rel: String, frames: Int, fps: Int32 = 24) async throws {
        let p = path(rel)
        try FileManager.default.createDirectory(atPath: (p as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        let w = try AVAssetWriter(outputURL: URL(fileURLWithPath: p), fileType: .mp4)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: 64, AVVideoHeightKey: 36,
        ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: 64, kCVPixelBufferHeightKey as String: 36,
        ])
        w.add(input)
        #expect(w.startWriting())
        w.startSession(atSourceTime: .zero)
        for i in 0..<frames {
            while !input.isReadyForMoreMediaData { try await Task.sleep(for: .milliseconds(2)) }
            var buf: CVPixelBuffer?
            CVPixelBufferPoolCreatePixelBuffer(nil, adaptor.pixelBufferPool!, &buf)
            #expect(adaptor.append(buf!, withPresentationTime: CMTime(value: CMTimeValue(i), timescale: fps)))
        }
        input.markAsFinished()
        w.endSession(atSourceTime: CMTime(value: CMTimeValue(frames), timescale: fps))
        await w.finishWriting()
        #expect(w.status == .completed, "\(String(describing: w.error))")
    }

    /// Starts a program whose command line names `rel`, like an MCP server npx runs. Stop it with terminate().
    func runningProgram(using rel: String) throws -> Process {
        try file(rel, text: "")
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/tail")
        p.arguments = ["-f", path(rel)]
        p.standardOutput = FileHandle.nullDevice
        try p.run()
        return p
    }
}

@Suite struct ScannerTests {
    /// Ejecting a disk cancels its scan, so the scan must stop and return nothing.
    @Test func scansCanBeCancelled() throws {
        let f = try Fixture()
        try f.file("a/b.bin", mb: 2)
        let stop = ScanCancellation()
        #expect(ScanTree.scan(roots: [f.root], cancellation: ScanCancellation()) != nil)
        stop.cancel()
        #expect(ScanTree.scan(roots: [f.root], cancellation: stop) == nil)
    }

    @Test func clonesAndHardLinksAreCountedOnce() throws {
        let f = try Fixture()
        try f.file("a.bin", mb: 4)
        try f.clone("a.bin", "b.bin")
        try f.clone("a.bin", "c.bin")
        try f.hardlink("a.bin", "hl.bin")
        try f.file("d.bin", mb: 2)
        let t = f.scan()
        let mb = 1 << 20
        // 4 MiB shared group counted once + 2 MiB unique file.
        #expect(t.uniqueTotal >= UInt64(6 * mb) && t.uniqueTotal < UInt64(6 * mb + 200_000))
        // Fair shares add up to the same total.
        let root = t.children(ScanTree.root)[0]
        let size = t.size(root)
        #expect(abs(Int64(size) - Int64(t.uniqueTotal)) < Int64(mb / 2))
    }

    @Test func dependencyTreesAreFoldedAndMarkersFound() throws {
        let f = try Fixture()
        try f.file("app/package.json", text: "{}")
        try f.file("app/pnpm-lock.yaml", text: "lock")
        for i in 0..<30 { try f.file("app/node_modules/pkg\(i)/lib/index.js", text: "x") }
        try f.file("app/node_modules/big/blob.bin", mb: 2)
        let t = f.scan()
        let app = try #require(t.find(f.path("app")))
        #expect(t.has(app, marker: SM_M_PACKAGE_JSON))
        #expect(t.has(app, marker: SM_M_LOCK_PNPM))
        let nm = try #require(t.find(f.path("app/node_modules")))
        #expect(t.has(nm, flag: SM_F_COLLAPSED))
        #expect(t.children(nm).isEmpty)
        #expect(t.size(nm) >= 2 << 20)
        #expect(t.node(nm).pointee.t_files == 31)
    }

    @Test func snapshotRoundTrip() throws {
        let f = try Fixture()
        try f.file("x/y/z.bin", mb: 2)
        let t = f.scan()
        let url = URL(fileURLWithPath: f.path("index.bin"))
        try t.save(to: url)
        let u = try ScanTree.load(from: url)
        #expect(u.count == t.count)
        #expect(u.uniqueTotal == t.uniqueTotal)
        #expect(u.find(f.path("x/y/z.bin")) != nil)
    }

    @Test func syntheticTreeFromFolderSizes() throws {
        let root = "/nonexistent/smd-demo"
        let t = try #require(ScanTree.synthetic(
            root: root,
            folders: [root + "/code/app/node_modules": 300, root + "/code/app": 50, root + "/Movies": 1000],
            folded: [root + "/code/app/node_modules"]))
        let app = try #require(t.find(root + "/code/app"))
        let nm = try #require(t.find(root + "/code/app/node_modules"))
        #expect(t.size(app) == 350)
        #expect(t.size(try #require(t.find(root))) == 1350)
        #expect(t.uniqueTotal == 1350)
        #expect(t.has(nm, flag: SM_F_COLLAPSED))
        #expect(!t.has(app, flag: SM_F_COLLAPSED))
        #expect(t.path(nm) == root + "/code/app/node_modules")
        #expect(t.sortedChildren(try #require(t.find(root))).map { t.name($0) } == ["Movies", "code"])
    }

    @Test func firmlinkPaths() {
        #expect(Firmlinks.userPath("/System/Volumes/Data/Users/a/b") == "/Users/a/b")
        #expect(Firmlinks.dataPath("/Users/a/b") == "/System/Volumes/Data/Users/a/b")
        #expect(Firmlinks.userPath("/System/Volumes/Data/.Spotlight-V100") == "/System/Volumes/Data/.Spotlight-V100")
    }
}

@Suite struct AccountingTests {
    @Test func cacheAndVenvFreeTogether() throws {
        let f = try Fixture()
        try f.file("cache/archive/w1.so", mb: 3)
        try f.file("cache/archive/only-cache.so", mb: 1)
        try f.clone("cache/archive/w1.so", "venv/lib/w1.so")
        try f.file("venv/lib/own.py", mb: 1)
        let acct = try #require(SharedAccounting(roots: [f.path("cache"), f.path("venv")]))
        let mb = UInt64(1 << 20)
        let cacheOnly = acct.freed(deleting: [0])
        #expect(cacheOnly.total >= mb && cacheOnly.total < 2 * mb)       // only the unshared file
        #expect(cacheOnly.trapped >= 3 * mb)
        let both = acct.freed(deleting: [0, 1])
        #expect(both.total >= 5 * mb && both.trapped == 0)
    }
}

@Suite struct RecognizerTests {
    func context(_ tree: ScanTree, sleep: Int = 30) -> RecognizeContext {
        var c = RecognizeContext(tree: tree, activity: ActivityIndex(), sleepAfterDays: sleep)
        c.allowAnyPath = true
        return c
    }

    @Test func projectArtifactsAndRestoreCommands() throws {
        let f = try Fixture()
        try f.file("proj/.git/HEAD", text: "ref")
        try f.file("proj/package.json", text: "{}")
        try f.file("proj/pnpm-lock.yaml", text: "lock")
        try f.file("proj/node_modules/x/big.bin", mb: 30)
        try f.file("proj/py/pyproject.toml", text: "[project]")
        try f.file("proj/py/uv.lock", text: "lock")
        try f.file("proj/py/.venv/pyvenv.cfg", text: "home = /usr/bin")
        try f.file("proj/py/.venv/lib/site.bin", mb: 30)
        try f.file("proj/rs/Cargo.toml", text: "[package]")
        try f.file("proj/rs/target/CACHEDIR.TAG", text: "Signature: 8a477f597d28d172789f06886806bc55")
        try f.file("proj/rs/target/debug/app", mb: 30)
        try f.file("proj/other/target/data.bin", mb: 30)   // not a Rust project: keep
        f.age(days: 120)
        let (things, venvs) = ProjectRecognizer.recognize(context(f.scan()))
        let p = try #require(things.first)
        let byKind = Dictionary(p.items.map { ($0.label, $0) }, uniquingKeysWith: { a, _ in a })
        #expect(byKind["node_modules"]?.restore == "pnpm install")
        #expect(byKind["venv"]?.restore == "uv sync")
        #expect(byKind["target"]?.restore == "cargo build")
        #expect(p.items.filter { $0.label == "target" }.count == 1)
        let allPre = p.items.allSatisfy { $0.preselected }
        #expect(allPre)
        #expect(venvs.count == 1)
    }

    @Test func activeProjectsAreNotPreselected() throws {
        let f = try Fixture()
        try f.file("proj/.git/HEAD", text: "ref")
        try f.file("proj/package.json", text: "{}")
        try f.file("proj/package-lock.json", text: "{}")
        try f.file("proj/node_modules/x/big.bin", mb: 30)
        let (things, _) = ProjectRecognizer.recognize(context(f.scan()))
        let anyPre = things.first?.items.contains { $0.preselected } ?? false
        #expect(!anyPre)
    }

    /// An external disk: projects anywhere on it, but not in its top-level dot folders
    /// (.vscode-server moved off the home folder is full of package.json + node_modules).
    @Test func externalDiskProjects() async throws {
        let f = try Fixture()
        try f.file("package.json", text: "{}")   // the disk itself is not a project
        try f.file("work/proj/.git/HEAD", text: "ref")
        try f.file("work/proj/package.json", text: "{}")
        try f.file("work/proj/package-lock.json", text: "{}")
        try f.file("work/proj/node_modules/x/big.bin", mb: 30)
        try f.file(".vscode-server/extensions/ext/package.json", text: "{}")
        try f.file(".vscode-server/extensions/ext/package-lock.json", text: "{}")
        try f.file(".vscode-server/extensions/ext/node_modules/y/big.bin", mb: 30)
        try f.file("Offload/bun/install/global/package.json", text: "{}")
        try f.file("Offload/bun/install/global/bun.lock", text: "{}")
        try f.file("Offload/bun/install/global/node_modules/z/big.bin", mb: 30)
        f.age(days: 120)
        let disk = ExternalVolume(name: "Test", path: f.root, uuid: "test", total: 0, free: 0)
        let report = await Recognize.external(tree: f.scan(), volume: disk)
        let projects = report.things.filter { $0.kind == .project }
        #expect(projects.map(\.path) == [f.path("work/proj")])
        #expect(projects.first?.items.first?.preselected == true)
        #expect(report.things.allSatisfy { $0.kind == .project || $0.kind == .media })
    }

    /// Frames match only the video rendered from them. Each case below matched under the old
    /// rule (frame count within 3% of any video found going up to the project folder).
    @Test func framesMatchOnlyTheirOwnVideo() async throws {
        let f = try Fixture()
        try f.frames("show/ep1/frames", count: 320)
        try f.frames("show/ep2/frames", count: 321)    // its own video is gone; ep1's is one frame off
        try f.frames("pix/frames", count: 330)
        try f.frames("solo/render", count: 310)
        try await f.video("show/ep1/ep1.mp4", frames: 320)
        try await f.video("solo/render/final.mp4", frames: 310)     // saved among its own frames
        try await f.video("pix/out/near.mp4", frames: 340)          // 2.9% off
        try f.file("wbd/repo/.git/HEAD", text: "ref")
        try await f.video("wbd/repo/build/body.mp4", frames: 330)   // same count, but another project's
        let things = await FrameSequenceRecognizer.recognize(context(f.scan()))
        func tier(_ rel: String) -> Tier? {
            things.flatMap(\.items).first { $0.path == f.path(rel) }?.tier
        }
        #expect(tier("show/ep1/frames") == .regenerable)
        #expect(things.flatMap(\.items).first { $0.path == f.path("show/ep1/frames") }?.reason.contains("ep1.mp4") == true)
        #expect(tier("solo/render") == .regenerable)
        #expect(tier("show/ep2/frames") == .yours)
        #expect(tier("pix/frames") == .yours)
    }

    @Test func npxPackages() throws {
        let f = try Fixture()
        func install(_ hash: String, _ dep: String, _ version: String) throws {
            try f.file("npx/\(hash)/package.json", text: #"{"dependencies":{"\#(dep)":"*"}}"#)
            try f.file("npx/\(hash)/node_modules/\(dep)/package.json", text: #"{"version":"\#(version)"}"#)
            try f.file("npx/\(hash)/node_modules/\(dep)/big.bin", mb: 20)
        }
        try install("aaa", "cowsay", "1.6.0")
        try install("bbb", "cowsay", "1.5.0")
        try install("ccc", "some-mcp-server", "2.0.0")
        // Asked for several packages at once: named after the one with a command.
        try f.file("npx/ddd/package.json", text: #"{"dependencies":{"a-plugin":"*","the-tool":"*"}}"#)
        try f.file("npx/ddd/node_modules/a-plugin/package.json", text: #"{"version":"1.0.0"}"#)
        try f.file("npx/ddd/node_modules/the-tool/package.json", text: #"{"version":"3.1.0","bin":{"the-tool":"cli.js"}}"#)
        try f.file("npx/ddd/node_modules/the-tool/big.bin", mb: 20)
        let server = try f.runningProgram(using: "npx/ccc/node_modules/some-mcp-server/index.js")
        defer { server.terminate() }
        let tree = f.scan()
        let later = RecognizeContext(tree: tree, activity: ActivityIndex(), now: Date().addingTimeInterval(30 * 86400))
        let t = try #require(DevCacheRecognizer.npx(later, base: f.path("npx")))
        let cowsay = try #require(t.items.first { $0.label == "cowsay" })
        #expect(t.items.count == 2)   // the running one is left out
        #expect(t.items.contains { $0.label.hasPrefix("the-tool ") && $0.reason.contains("3.1.0") })
        guard case .deleteAll(let paths) = cowsay.action else { Issue.record("one item for both versions"); return }
        #expect(Set(paths) == [f.path("npx/aaa"), f.path("npx/bbb")])
        #expect(cowsay.reason.contains("1.5.0, 1.6.0") || cowsay.reason.contains("1.5.0、1.6.0"))
        #expect(cowsay.preselected)
        // Installed just now: Clean Up would skip them, so nothing is offered.
        #expect(DevCacheRecognizer.npx(context(tree), base: f.path("npx")) == nil)
    }

    // MARK: bun cache

    /// `env -i` with only what bun needs: the tests below must not inherit the machine's
    /// HOME, $BUN_INSTALL or bunfig, or a bug here could clear a real cache.
    /// A stand-in for the tool: answers where it would clean, records every command, and
    /// never touches the host's cache.
    final class FakeTool: @unchecked Sendable {
        var target: String?
        var calls: [[String]] = []
        func resolver(_ project: String, _ env: [String: String]) -> String? { target }
        func runner(_ argv: [String], _ cwd: String?, _ env: [String: String],
                    _ cancel: () -> Bool) -> ShellResult {
            calls.append(argv)
            return ShellResult(status: 0, stdout: "", stderr: "")
        }
    }

    static func bunEnv(_ home: String, _ bun: String, _ extra: [String: String] = [:]) -> [String] {
        var e = ["HOME=" + home, "PATH=/usr/bin:/bin:/usr/sbin:/sbin:" + ((bun as NSString).deletingLastPathComponent)]
        for (k, v) in extra.sorted(by: { $0.key < $1.key }) { e.append("\(k)=\(v)") }
        return e
    }

    /// The app is opened from Finder, so its working directory is "/", where bun's
    /// `pm cache rm` finds no package.json. It runs from a project of ours instead, and the
    /// item tells the executor which folder that command must still clear.
    @Test func bunCacheRunsItsOwnCommandInOurProject() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        try f.file("project/package.json", text: #"{"private":true}"#)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let t = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                    cacheDir: { _ in f.path(".bun/install/cache") },
                                                    running: { [] }))
        #expect(t.id == "cache:bun")
        #expect(t.items.count == 1)
        let item = t.items[0]
        #expect(item.action == .command(argv: ["bun", "pm", "cache", "rm"], cwd: f.path("project")))
        #expect(item.target == .bunCache(project: f.path("project"), path: f.path(".bun/install/cache"),
                                         real: CommandTarget.canonical(f.path(".bun/install/cache")),
                                         folder: FolderID.of(f.path(".bun/install/cache"))))
        #expect(item.tier == .regenerable)
        #expect(item.restore != nil)
        #expect(item.preselected)
    }

    /// The cache was written just now: Clean Up would skip it, so it is not in the default
    /// plan and says why.
    @Test func bunCacheIsNotPreselectedWhileFresh() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        try f.file("project/package.json", text: #"{"private":true}"#)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                       cacheDir: { _ in f.path(".bun/install/cache") },
                                                       running: { [] })?.items[0])
        #expect(!item.preselected)
        #expect(!item.warnings.isEmpty)
    }

    /// The root's own timestamp can be old while a package deep inside was rewritten today:
    /// the newest node in the cache decides, not the root alone.
    @Test func bunCacheIsNotPreselectedWhenOnlyADeepFileIsNew() throws {
        let f = try Fixture()
        try f.file("project/package.json", text: #"{"private":true}"#)
        try f.file(".bun/install/cache/pkg/a.tgz", mb: 60)
        f.age(days: 30)
        try f.file(".bun/install/cache/pkg/a.tgz", mb: 60)   // rewritten now, root untouched
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                       cacheDir: { _ in f.path(".bun/install/cache") },
                                                       running: { [] })?.items[0])
        #expect(!item.preselected)
        #expect(!item.warnings.isEmpty)
    }

    /// A guiding item does nothing by itself, so it is never ticked, however old the cache is.
    @Test func bunCacheGuideIsNeverPreselected() throws {
        let f = try Fixture()
        try f.file("project/package.json", text: #"{"private":true}"#)
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        f.age(days: 30)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                       cacheDir: { _ in f.path("elsewhere") },
                                                       running: { [] })?.items[0])
        #expect(item.tier == .guide)
        #expect(item.action == .none)
        #expect(!item.preselected)
    }

    /// The project has no manifest, so bun can't be asked anything: guide, never tick.
    @Test func bunCacheGuidesWithoutAUsableProject() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        try f.file("project/README.txt", text: "no package.json")
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                       cacheDir: { _ in f.path(".bun/install/cache") })?.items[0])
        #expect(item.tier == .guide)
        #expect(!item.preselected)
    }

    /// Can't list running programs: don't guess, leave it unticked and say why.
    @Test func bunCacheIsNotPreselectedWhenRunningProgramsAreUnknown() throws {
        let f = try Fixture()
        try f.file("project/package.json", text: #"{"private":true}"#)
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                       cacheDir: { _ in f.path(".bun/install/cache") },
                                                       running: { nil })?.items[0])
        #expect(!item.preselected)
        #expect(item.warnings.contains { $0.contains("没法确认") || $0.contains("can't tell") })
    }

    /// A program running from the cache is using it: not in the default plan either.
    @Test func bunCacheIsNotPreselectedWhileInUse() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        let server = try f.runningProgram(using: ".bun/install/cache/in-use.js")
        defer { server.terminate() }
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: false)?.items[0])
        #expect(!item.preselected)
        #expect(item.warnings.contains { $0.contains("PID") || $0.contains(String(server.processIdentifier)) })
    }

    /// Nothing to run: the folder is deleted, as the command would have.
    @Test func bunCacheIsDeletedWhenBunIsMissing() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        #expect(item.action == .delete(path: f.path(".bun/install/cache")))
        #expect(item.target == .bunCacheDelete(path: f.path(".bun/install/cache"),
                                              real: CommandTarget.canonical(f.path(".bun/install/cache")),
                                              folder: FolderID.of(f.path(".bun/install/cache"))))
        #expect(item.preselected)
    }

    /// bun links cached files into projects: deleting the cache frees only the part no
    /// project still holds, and the item says its estimate is a conservative lower bound.
    @Test func bunCacheEstimateExcludesSharedData() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/shared.bin", mb: 120)
        try f.hardlink(".bun/install/cache/shared.bin", "project/node_modules/shared.bin")
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(),
                                 now: Date().addingTimeInterval(30 * 86400), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: false)?.items[0])
        #expect(item.estimate < item.bytes)
        #expect(item.estimateIsLowerBound)
        #expect(item.warnings.contains { $0.contains("下界") || $0.contains("lower bound") })
    }

    /// A folder the recognizer must not read (privacy): not listed at all.
    @Test func bunCacheOffLimitsIsSkipped() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/some-package-1.0.0.tgz", mb: 60)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.root)
        c.allowAnyPath = true
        c.offLimits = [f.path(".bun")]
        #expect(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                      cacheDir: { _ in f.path(".bun/install/cache") }) == nil)
    }

    /// The command's target is the cache bun resolves from its environment: run from a
    /// project of ours, with an empty environment and an isolated home, it clears exactly
    /// that one and leaves another cache alone. bun is asked first, and the test aborts if
    /// the answer is not the fixture folder: checking after `rm` would be too late.
    @Test(.enabled(if: Shell.which("bun") != nil, "bun is not installed"))
    func bunCacheRmClearsOnlyTheListedCache() throws {
        let bun = try #require(Shell.which("bun"))
        let f = try Fixture()
        try f.file("home/.bun/install/cache/some-package-1.0.0.tgz", mb: 1)
        try f.file("other/.bun/install/cache/keep.tgz", mb: 1)
        try f.file("project/package.json", text: #"{"private":true}"#)
        let listed = f.path("home/.bun/install/cache")
        let env = ["/usr/bin/env", "-i"] + Self.bunEnv(f.path("home"), bun)
        let ask = Shell.run(env + [bun, "pm", "cache"], cwd: f.path("project"))
        let resolved = try #require(ask.ok ? ask.stdout.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                                    "bun pm cache: \(ask.stderr)")
        // Abort before `rm` unless bun names exactly the fixture folder we intend to clear.
        try #require(DevCacheRecognizer.samePath(resolved, listed),
                     "bun resolves \(resolved), expected \(listed)")
        let r = Shell.run(env + [bun, "pm", "cache", "rm"], cwd: f.path("project"))
        #expect(r.ok, "bun pm cache rm: \(r.stderr)")
        #expect(!FileManager.default.fileExists(atPath: f.path("home/.bun/install/cache/some-package-1.0.0.tgz")))
        #expect(FileManager.default.fileExists(atPath: f.path("other/.bun/install/cache/keep.tgz")))
    }

    /// $BUN_INSTALL sends the same command to `$BUN_INSTALL/install/cache`, not the folder
    /// the item lists: that is why the recognizer guides instead of running it there.
    @Test(.enabled(if: Shell.which("bun") != nil, "bun is not installed"))
    func bunCacheRmFollowsCustomBunInstall() throws {
        let bun = try #require(Shell.which("bun"))
        let f = try Fixture()
        try f.file("listed/.bun/install/cache/listed.tgz", mb: 1)
        try f.file("custom/install/cache/elsewhere.tgz", mb: 1)
        try f.file("project/package.json", text: #"{"private":true}"#)
        let env = ["/usr/bin/env", "-i"] + Self.bunEnv(f.path("listed"), bun, ["BUN_INSTALL": f.path("custom")])
        let ask = Shell.run(env + [bun, "pm", "cache"], cwd: f.path("project"))
        let resolved = try #require(ask.ok ? ask.stdout.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                                    "bun pm cache: \(ask.stderr)")
        // Not just "anything but the default": it has to be exactly this fixture's cache.
        let expected = f.path("custom/install/cache")
        try #require(DevCacheRecognizer.samePath(resolved, expected),
                     "bun resolves \(resolved), expected \(expected)")
        let r = Shell.run(env + [bun, "pm", "cache", "rm"], cwd: f.path("project"))
        #expect(r.ok, "bun pm cache rm: \(r.stderr)")
        #expect(!FileManager.default.fileExists(atPath: f.path("custom/install/cache/elsewhere.tgz")))
        #expect(FileManager.default.fileExists(atPath: f.path("listed/.bun/install/cache/listed.tgz")))
    }

    /// bun's own answer decides whether `cache rm` clears the folder the item lists: the
    /// default resolves to it, $BUN_INSTALL resolves to another one.
    @Test(.enabled(if: Shell.which("bun") != nil, "bun is not installed"))
    func bunCacheDirIsWhatBunSays() throws {
        let bun = try #require(Shell.which("bun"))
        let f = try Fixture()
        try f.file("home/.bun/install/cache/p.tgz", mb: 1)
        try f.file("project/package.json", text: #"{"private":true}"#)
        let listed = f.path("home/.bun/install/cache")
        let base = ["/usr/bin/env", "-i"] + Self.bunEnv(f.path("home"), bun)
        let ask = Shell.run(base + [bun, "pm", "cache"], cwd: f.path("project"))
        let resolved = try #require(ask.ok ? ask.stdout.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                                    "bun pm cache: \(ask.stderr)")
        // The default has to be exactly the fixture folder, not merely "some path".
        try #require(DevCacheRecognizer.samePath(resolved, listed),
                     "bun resolves \(resolved), expected \(listed)")
        let again = Shell.run(base + ["BUN_INSTALL=" + f.path("custom"), bun, "pm", "cache"],
                              cwd: f.path("project"))
        let custom = try #require(again.ok ? again.stdout.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                                  "bun pm cache: \(again.stderr)")
        #expect(!DevCacheRecognizer.samePath(custom, listed))
    }

    /// The plan says one folder; the person changes $BUN_INSTALL before it runs. The
    /// executor asks bun again — from a fixture HOME so no host bunfig can take part — sees
    /// another folder, and leaves both caches alone.
    @Test func executorSkipsWhenBunCacheMovedAfterPlanning() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        try f.file("elsewhere/install/cache/other.tgz", mb: 1)
        try f.file("project/package.json", text: #"{"private":true}"#)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                          cacheDir: { _ in f.path("home/.bun/install/cache") },
                                                          running: { [] })?.items[0])
        #expect(planned.action == .command(argv: ["bun", "pm", "cache", "rm"], cwd: f.path("project")))
        let tool = FakeTool()
        tool.target = f.path("elsewhere/install/cache")
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner)
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        // It skipped because the target moved, not because the query failed.
        #expect(out[0].message.contains("elsewhere"))
        // And the cleanup command never ran.
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: f.path("home/.bun/install/cache/listed.tgz")))
        #expect(FileManager.default.fileExists(atPath: f.path("elsewhere/install/cache/other.tgz")))
    }

    /// A report written before the target field existed carries bun's command with no record
    /// of the verified folder: it must not run after an upgrade.
    @Test func executorSkipsOldBunPlanWithoutATarget() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/listed.tgz", mb: 60)
        let old = ReclaimItem(id: "cache:bun", label: "bun download cache", path: f.path(".bun/install/cache"),
                              bytes: 60 << 20, tier: .regenerable,
                              action: .command(argv: ["bun", "pm", "cache", "rm"], cwd: nil),
                              reason: "an old report", preselected: true)
        #expect(old.target == nil)
        // Round-trip through JSON: an old report had no target key at all.
        let data = try JSONEncoder().encode(old)
        let stale = try JSONDecoder().decode(ReclaimItem.self, from: data)
        #expect(stale.target == nil)
        // A fixture tool, so a broken guard cannot launch bun against the host cache.
        let tool = FakeTool()
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner)
        let out = ex.run([stale])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(out[0].message.contains("旧版本") || out[0].message.contains("predates"))
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: f.path(".bun/install/cache/listed.tgz")))
    }

    /// The parent of the cache is turned into a symlink after the preview. The canonical
    /// folder the plan verified no longer matches, so the command is not run there and both
    /// caches keep their marker.
    @Test func executorSkipsWhenTheCacheParentBecameASymlink() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        try f.file("other/install/cache/keep.tgz", mb: 1)
        try f.file("project/package.json", text: #"{"private":true}"#)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                          cacheDir: { _ in f.path("home/.bun/install/cache") },
                                                          running: { [] })?.items[0])
        // Redirect the parent (`install`), not the cache folder itself.
        let moved = f.path("home/.bun/install-real")
        try FileManager.default.moveItem(atPath: f.path("home/.bun/install"), toPath: moved)
        try FileManager.default.createSymbolicLink(atPath: f.path("home/.bun/install"),
                                                   withDestinationPath: moved)
        let tool = FakeTool()
        tool.target = f.path("home/.bun/install/cache")   // the tool still names the same spelling
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner)
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        // The reason names the mismatch and says nothing was removed.
        #expect(out[0].message.contains("没有清理") || out[0].message.contains("nothing was removed"))
        #expect(out[0].message.contains("install"))
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: moved + "/cache/listed.tgz"))
        #expect(FileManager.default.fileExists(atPath: f.path("other/install/cache/keep.tgz")))
    }

    /// With no bun the folder is deleted, and that fallback carries the same protection: a
    /// parent redirected after the preview stops the delete, and the data survives.
    @Test func executorSkipsDeleteWhenTheCacheParentMoved() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        #expect(planned.action == .delete(path: f.path("home/.bun/install/cache")))
        let moved = f.path("home/.bun/install-real")
        try FileManager.default.moveItem(atPath: f.path("home/.bun/install"), toPath: moved)
        try FileManager.default.createSymbolicLink(atPath: f.path("home/.bun/install"),
                                                   withDestinationPath: moved)
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [], toolInstalled: { _ in false })
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(out[0].message.contains("改到别处") || out[0].message.contains("moved"))
        #expect(FileManager.default.fileExists(atPath: moved + "/cache/listed.tgz"))
    }

    /// The folder is replaced by a regular file after the preview. The command must not be
    /// handed to bun, and the file stays.
    @Test func executorSkipsWhenTheCacheBecameAPlainFile() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        try f.file("project/package.json", text: #"{"private":true}"#)
        let cache = f.path("home/.bun/install/cache")
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                          cacheDir: { _ in cache },
                                                          running: { [] })?.items[0])
        // Same path, now a regular file.
        try FileManager.default.removeItem(atPath: cache)
        try Data("not a cache".utf8).write(to: URL(fileURLWithPath: cache))
        let tool = FakeTool()
        tool.target = cache
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner)
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: cache))
    }

    /// Another folder is put at the cache's path after the preview: same spelling, same real
    /// path, different directory. bun is never asked to clear it, and its marker survives.
    @Test func executorSkipsWhenTheCacheFolderWasReplaced() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        try f.file("project/package.json", text: #"{"private":true}"#)
        let cache = f.path("home/.bun/install/cache")
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                          cacheDir: { _ in cache },
                                                          running: { [] })?.items[0])
        try FileManager.default.moveItem(atPath: cache, toPath: f.path("home/.bun/install/cache-old"))
        try f.file("home/.bun/install/cache/marker.txt", text: "not in the preview")
        let tool = FakeTool()
        tool.target = cache
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner)
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(out[0].message.contains("另一个目录") || out[0].message.contains("another folder"))
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: cache + "/marker.txt"))
    }

    /// The no-bun delete has the same protection: a different folder at the same path is
    /// left alone with its marker.
    @Test func executorSkipsDeleteWhenTheCacheFolderWasReplaced() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        let cache = f.path("home/.bun/install/cache")
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        try FileManager.default.moveItem(atPath: cache, toPath: f.path("home/.bun/install/cache-old"))
        try f.file("home/.bun/install/cache/marker.txt", text: "not in the preview")
        let tool = FakeTool()
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner,
                          toolInstalled: { _ in false })
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(out[0].message.contains("另一个目录") || out[0].message.contains("another folder"))
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: cache + "/marker.txt"))
    }

    /// The plan deletes the folder because bun was missing; by the time it runs bun is
    /// there (installed since, or the CLI sees another PATH than the app did). Nothing is
    /// deleted: a fresh scan should pick bun's own command.
    @Test func executorSkipsDeleteOnceBunIsAvailable() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let planned = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        let tool = FakeTool()
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner,
                          toolInstalled: { $0 == "bun" })
        let out = ex.run([planned])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(out[0].message.contains("重新扫描") || out[0].message.contains("scan again"))
        #expect(tool.calls.isEmpty)
        #expect(FileManager.default.fileExists(atPath: f.path("home/.bun/install/cache/listed.tgz")))
    }

    /// The guards must not block everything: with nothing changed since the preview, the
    /// command runs once and the no-bun delete removes the folder.
    @Test func executorRunsBunCleanupWhenNothingChanged() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 60)
        try f.file("project/package.json", text: #"{"private":true}"#)
        let cache = f.path("home/.bun/install/cache")
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.path("home"))
        c.allowAnyPath = true
        let command = try #require(DevCacheRecognizer.bun(c, installed: true, project: f.path("project"),
                                                          cacheDir: { _ in cache },
                                                          running: { [] })?.items[0])
        let tool = FakeTool()
        tool.target = cache
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [],
                          commandResolver: tool.resolver, commandRunner: tool.runner)
        let ran = ex.run([command])
        #expect(ran.count == 1)
        #expect(ran[0].status != .skipped, "\(ran[0].message)")
        #expect(tool.calls == [["bun", "pm", "cache", "rm"]])

        let delete = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        let ex2 = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                           confirmForceQuit: nil, agentFolders: [], toolInstalled: { _ in false })
        let out = ex2.run([delete])
        #expect(out.count == 1)
        #expect(out[0].status != .skipped, "\(out[0].message)")
        #expect(!FileManager.default.fileExists(atPath: f.path("home/.bun/install/cache/listed.tgz")))
    }

    /// A target recorded before the folder identity existed can't tell a replaced folder
    /// from the one it verified: it asks for a fresh scan, and still decodes.
    @Test func bunTargetWithoutAFolderIdentityAsksForAScan() throws {
        let f = try Fixture()
        try f.file("home/.bun/install/cache/listed.tgz", mb: 1)
        let cache = f.path("home/.bun/install/cache")
        let t = CommandTarget.bunCacheDelete(path: cache, real: CommandTarget.canonical(cache))
        let why = try #require(t.mismatch(installed: { _ in false }))
        #expect(why.contains("重新扫描") || why.contains("scan again"))
        // The shape such a report has on disk: no `folder` key at all.
        let json = #"{"bunCacheDelete":{"path":"\#(cache)","real":"\#(CommandTarget.canonical(cache))"}}"#
        #expect(try JSONDecoder().decode(CommandTarget.self, from: Data(json.utf8)) == t)
    }

    /// A large regular file named `cache` is not a cache folder: it is never listed.
    @Test func bunCacheIgnoresAPlainFileNamedCache() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache", mb: 60)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.root)
        c.allowAnyPath = true
        #expect(DevCacheRecognizer.bun(c, installed: false, running: { [] }) == nil)
    }

    /// An old report carries a plain delete with no verified folder: it is skipped too.
    @Test func executorSkipsOldBunDeleteWithoutATarget() throws {
        let f = try Fixture()
        try f.file(".bun/install/cache/listed.tgz", mb: 60)
        let stale = ReclaimItem(id: "cache:bun", label: "bun download cache", path: f.path(".bun/install/cache"),
                                bytes: 60 << 20, tier: .regenerable,
                                action: .delete(path: f.path(".bun/install/cache")),
                                reason: "an old report", preselected: true)
        #expect(stale.target == nil)
        let ex = Executor(store: nil, log: { _ in }, note: nil, isCancelled: { false }, elevate: nil,
                          confirmForceQuit: nil, agentFolders: [], toolInstalled: { _ in false })
        let out = ex.run([stale])
        #expect(out.count == 1)
        #expect(out[0].status == .skipped)
        #expect(FileManager.default.fileExists(atPath: f.path(".bun/install/cache/listed.tgz")))
    }

    /// No change time in the index and the folder itself unreadable: no evidence, no tick.
    @Test func bunCacheIsNotPreselectedWithoutAChangeTime() throws {
        let f = try Fixture()
        try f.file("project/package.json", text: #"{"private":true}"#)
        try f.file(".bun/install/cache/pkg/a.tgz", mb: 60)
        let tree = f.scan()
        let node = try #require(tree.find(f.path(".bun/install/cache")))
        tree.node(node).pointee.t_newest = 0
        try FileManager.default.removeItem(atPath: f.path(".bun/install/cache"))
        var c = RecognizeContext(tree: tree, activity: ActivityIndex(), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        #expect(!item.preselected)
        #expect(item.warnings.contains { $0.contains("修改时间") || $0.contains("when it last changed") })
    }

    /// Only the whole cache's timestamps can justify a tick: the folder's own mtime is put
    /// back 30 days, but its ctime is "now", which `Guards.recentChange` reads. A tick here
    /// proves the decision comes from the index's newest node, not the folder alone.
    @Test func bunCacheIsPreselectedWhenTheWholeCacheIsOld() throws {
        let f = try Fixture()
        try f.file("project/package.json", text: #"{"private":true}"#)
        try f.file(".bun/install/cache/pkg/a.tgz", mb: 60)
        f.age(days: 30)
        var c = RecognizeContext(tree: f.scan(), activity: ActivityIndex(), home: f.root)
        c.allowAnyPath = true
        let item = try #require(DevCacheRecognizer.bun(c, installed: false, running: { [] })?.items[0])
        #expect(item.preselected)
    }

    @Test func frameSequenceVersusCameraBurst() throws {
        let f = try Fixture()
        for i in 0..<320 { try f.png(String(format: "render/frames/%05d.png", i)) }
        #expect(FrameSequenceRecognizer.inspect(f.path("render/frames"))?.count == 320)
        for i in 0..<320 { try f.png(String(format: "photos/IMG_%04d.jpg", i), cameraMake: "Apple") }
        #expect(FrameSequenceRecognizer.inspect(f.path("photos")) == nil)
        for i in 0..<320 { try f.png(String(format: "comfy/ComfyUI_%05d_.png", i)) }
        #expect(FrameSequenceRecognizer.inspect(f.path("comfy")) == nil)
    }

    /// The map offers Clean Up only for a block that is itself a listed item, or that an item's
    /// action removes; never for what is inside one, a thing's own folder, or a guide.
    @Test func mapAddsOnlyListedItems() throws {
        let f = try Fixture()
        try f.file("proj/.git/HEAD", text: "ref")
        try f.file("proj/package.json", text: "{}")
        try f.file("proj/pnpm-lock.yaml", text: "lock")
        try f.file("proj/node_modules/x/big.bin", mb: 30)
        try f.file("Movies/clip.mov", mb: 3)
        f.age(days: 120)
        let tree = f.scan()
        let ctx = context(tree)
        let (projects, _) = ProjectRecognizer.recognize(ctx)
        let large = LargeFileRecognizer.recognize(ctx, covered: projects.flatMap { $0.items.compactMap(\.path) }, apps: [],
                                                  minBytes: 2_000_000)
        let app = f.path("Apps/Foo.app"), data = f.path("Library/Foo")
        let uninstall = ReclaimItem(id: "apps:uninstall:" + app, label: "Uninstall Foo", path: app, bytes: 2, tier: .yours,
                                    action: .compound(actions: [.trash(path: app), .trash(path: data)]), reason: "", preselected: false)
        let guide = ReclaimItem(id: "guide:foo", label: "Foo", path: data + "/Cache", bytes: 1, tier: .guide, action: .none,
                                reason: "", preselected: false)
        let things = projects + large + [Thing(id: "app:" + app, kind: .app, title: "Foo", path: app, bytes: 2, items: [uninstall, guide])]
        // Blocks as the map names them: paths from the tree.
        func ids(_ rel: String) -> [String] {
            let p = tree.find(f.path(rel)).map(tree.path) ?? f.path(rel)
            return Report.items(at: p, in: things).map(\.item.id)
        }

        #expect(ids("Movies/clip.mov") == ["large:" + f.path("Movies/clip.mov")])
        #expect(Report.items(at: f.path("Movies/clip.mov"), in: things).first?.thing.kind == .largeFile)
        #expect(ids("proj/node_modules") == ["art:" + f.path("proj/node_modules")])
        #expect(ids("proj/node_modules/x/big.bin").isEmpty)   // inside an item
        #expect(ids("proj").isEmpty)                          // a project, not an item
        #expect(ids("Movies").isEmpty)
        #expect(ids("Apps/Foo.app") == [uninstall.id])
        #expect(ids("Library/Foo") == [uninstall.id])          // removed with the app
        #expect(ids("Library/Foo/Cache").isEmpty)              // a guide can't be selected
    }
}

/// A stop request that can be set from another thread.
final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var on = false
    func set() { lock.withLock { on = true } }
    var isSet: Bool { lock.withLock { on } }
}

@Suite struct SafetyTests {
    @Test func deniedLocations() {
        let h = NSHomeDirectory()
        #expect(Guards.isDenied(h + "/Library/Mobile Documents/com~apple~CloudDocs/a"))
        #expect(Guards.isDenied(h + "/Pictures/Photos Library.photoslibrary"))
        #expect(Guards.isDenied(h + "/workspace/x/.git"))
        #expect(Guards.isDenied(h))
        #expect(Guards.isDenied("/Volumes"))
        #expect(Guards.isDenied(Firmlinks.dataRoot))   // a disk's root folder
        #expect(!Guards.isDenied(h + "/workspace/x/node_modules"))
    }

    @Test func coveredItemsAreNotCountedTwice() {
        var a = ReclaimItem(id: "a", label: "a", path: nil, bytes: 10, tier: .regenerable, action: .none, reason: "", preselected: true)
        let b = ReclaimItem(id: "b", label: "b", path: nil, bytes: 5, tier: .regenerable, action: .none, reason: "", preselected: true)
        a.covers = ["b"]
        let t = Thing(id: "t", kind: .devCache, title: "t", path: nil, bytes: 10, items: [a, b])
        #expect(t.reclaimable == 10)
        #expect(Planner.plan(things: [t], selected: nil).freed == 10)
    }

    @Test func executorRefusesProtectedAndTrackedPaths() throws {
        let f = try Fixture()
        try FileManager.default.createDirectory(atPath: f.path("repo"), withIntermediateDirectories: true)
        #expect(Shell.run(["git", "init", "-q", f.path("repo")]).ok)
        try f.file("repo/out/final.mp4", mb: 1)
        #expect(Shell.run(["git", "-C", f.path("repo"), "add", "out/final.mp4"]).ok)
        let item = ReclaimItem(id: "x", label: "out", path: f.path("repo/out"), bytes: 1, tier: .regenerable,
                               action: .delete(path: f.path("repo/out")), reason: "", preselected: true)
        let o = Executor(store: nil, log: { _ in }).run([item])[0]
        #expect(o.status == .skipped)
        #expect(FileManager.default.fileExists(atPath: f.path("repo/out/final.mp4")))

        // A broken repo must also block deletion.
        try f.file("broken/.git/HEAD", text: "garbage")
        try f.file("broken/out/x.bin", mb: 1)
        let item2 = ReclaimItem(id: "y", label: "out", path: f.path("broken/out"), bytes: 1, tier: .regenerable,
                                action: .delete(path: f.path("broken/out")), reason: "", preselected: true)
        #expect(Executor(store: nil, log: { _ in }).run([item2])[0].status == .skipped)

        // Untracked, old, regenerable: deleted, and the space is measured.
        try f.file("plain/node_modules/x.bin", mb: 2)
        let item3 = ReclaimItem(id: "z", label: "nm", path: f.path("plain/node_modules"), bytes: 1, tier: .regenerable,
                                action: .delete(path: f.path("plain/node_modules")), reason: "", preselected: true)
        #expect(Executor(store: nil, log: { _ in }).run([item3])[0].status == .done)
        #expect(!FileManager.default.fileExists(atPath: f.path("plain/node_modules")))
    }

    @Test func runningProgramsKeepTheirFiles() throws {
        let f = try Fixture()
        try f.file("npx/ccc/node_modules/x.bin", mb: 1)
        let server = try f.runningProgram(using: "npx/ccc/node_modules/server.js")
        defer { server.terminate() }
        let item = ReclaimItem(id: "n", label: "npx", path: f.path("npx/ccc"), bytes: 1, tier: .regenerable,
                               action: .delete(path: f.path("npx/ccc")), reason: "", preselected: true)
        let o = Executor(store: nil, log: { _ in }).run([item])[0]
        #expect(o.status == .skipped)
        #expect(o.message.contains("tail") && o.message.contains("PID \(server.processIdentifier)"))   // says who
        #expect(FileManager.default.fileExists(atPath: f.path("npx/ccc/node_modules/x.bin")))
        // A folder whose name only starts the same is not in use.
        #expect(Guards.program(using: f.path("npx/cc"), in: Guards.runningPrograms() ?? []) == nil)
    }

    @Test func forceQuitRequiresConsentAndChecksForOtherUsersOfTheItem() throws {
        let f = try Fixture()
        let first = try f.runningProgram(using: "occupied/one")
        let second = try f.runningProgram(using: "occupied/two")
        defer {
            for process in [first, second] where process.isRunning { process.terminate() }
        }
        let dir = f.path("occupied")
        let item = ReclaimItem(id: "busy", label: "test cache", path: dir, bytes: 1, tier: .regenerable,
                               action: .delete(path: dir), reason: "", preselected: false)
        var confirmed: [Int32] = []
        let executor = Executor(store: nil, log: { _ in }, confirmForceQuit: { blocked, executable, pid in
            #expect(blocked.id == item.id)
            #expect(executable.hasSuffix("/tail"))
            #expect([first.processIdentifier, second.processIdentifier].contains(pid))
            confirmed.append(pid)
            return confirmed.count == 1
        })
        let partial = executor.run([item])
        #expect(partial.first?.status == .skipped)
        #expect(Set(confirmed) == Set([first.processIdentifier, second.processIdentifier]))
        #expect(FileManager.default.fileExists(atPath: dir))
        let remaining = [first, second].filter(\.isRunning)
        #expect(remaining.count == 1)
        let final = Executor(store: nil, log: { _ in }, confirmForceQuit: { _, _, pid in
            remaining.first?.processIdentifier == pid
        }).run([item])
        #expect(final.first?.status == .done)
        #expect(!FileManager.default.fileExists(atPath: dir))
    }

    @Test func cancellationDuringForceQuitConfirmationLeavesTheProgramRunning() throws {
        let f = try Fixture()
        let server = try f.runningProgram(using: "cache/sample")
        defer { if server.isRunning { server.terminate() } }
        let dir = f.path("cache")
        let item = ReclaimItem(id: "cache", label: "cache", path: dir, bytes: 1, tier: .regenerable,
                               action: .delete(path: dir), reason: "", preselected: false)
        let cancel = Flag()
        let result = Executor(store: nil, log: { _ in }, isCancelled: { cancel.isSet },
                              confirmForceQuit: { _, _, _ in cancel.set(); return true }).run([item])
        #expect(result.first?.status == .stopped)
        #expect(server.isRunning)
        #expect(FileManager.default.fileExists(atPath: f.path("cache/sample")))
    }

    /// What is ticked goes, however recently it changed: a download cache changes every time its
    /// tool runs. How recent a change is only decides what the recognizers tick by default.
    @Test func recentChangesDontHoldAnItemBack() throws {
        let f = try Fixture()
        try f.file("cache/pip/x.bin", mb: 1)
        try f.file("mine/clip.mov", mb: 1)
        let cache = ReclaimItem(id: "c", label: "pip", path: f.path("cache/pip"), bytes: 1, tier: .regenerable,
                                action: .delete(path: f.path("cache/pip")), reason: "", preselected: true)
        // A delete stands in for the Trash here, so the test leaves nothing in your Trash.
        let mine = ReclaimItem(id: "m", label: "clip", path: f.path("mine"), bytes: 1, tier: .yours,
                               action: .delete(path: f.path("mine")), reason: "", preselected: false)
        #expect(Guards.recentChange(f.path("cache/pip")) != nil)
        let out = Executor(store: nil, log: { _ in }).run([cache, mine])
        #expect(out.allSatisfy { $0.status == .done }, "\(out.map(\.message))")
        #expect(!FileManager.default.fileExists(atPath: f.path("cache/pip")))
        #expect(!FileManager.default.fileExists(atPath: f.path("mine")))
    }

    /// Stopped halfway through an item: what was done stays done, the rest is untouched, and it is not reported as done.
    @Test func stopInsideAnItemIsNotDone() throws {
        let f = try Fixture()
        try f.file("a/x.bin", mb: 1)
        try f.file("b/x.bin", mb: 1)
        let item = ReclaimItem(id: "c", label: "both", path: nil, bytes: 2, tier: .regenerable,
                               action: .compound(actions: [.delete(path: f.path("a")), .command(argv: ["sleep", "60"], cwd: nil),
                                                           .delete(path: f.path("b"))]),
                               reason: "", preselected: true)
        let stop = Flag()
        let out = Executor(store: nil, log: { if $0.contains("sleep") { stop.set() } },
                           isCancelled: { stop.isSet }).run([item])
        #expect(out[0].status == .stopped)
        #expect(!out[0].message.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: f.path("a")))
        #expect(FileManager.default.fileExists(atPath: f.path("b/x.bin")))

        // Stopped before the run began: nothing has an outcome, nothing is touched.
        #expect(Executor(store: nil, log: { _ in }, isCancelled: { true }).run([item]).isEmpty)
        #expect(FileManager.default.fileExists(atPath: f.path("b/x.bin")))
    }

    @Test func shellRunStopsWhenCancelled() {
        let stop = Flag()
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.2) { stop.set() }
        let started = Date()
        let r = Shell.run(["sleep", "60"], isCancelled: { stop.isSet })
        #expect(!r.ok)
        #expect(Date().timeIntervalSince(started) < 10)
    }

    /// A long `uv run` holds the cache lock: say so at once instead of waiting 5 minutes for it.
    @Test func uvWaitsForNoOne() {
        let running = [Guards.Program(pid: 7, command: "/bin/zsh -c uv run x"),
                       Guards.Program(pid: 29866, command: "uv run --frozen app --config config.yaml")]
        #expect(Executor.busy(["uv", "cache", "prune"], programs: running)?.pid == 29866)
        #expect(Executor.busy(["uv", "cache", "prune"], programs: [running[0]]) == nil)   // a shell that mentions uv
        #expect(Executor.busy(["npm", "cache", "clean", "--force"], programs: running) == nil)
        #expect(running[1].summary == "uv run --frozen app --config config.yaml")
        #expect(Guards.Program(pid: 1, command: "/Users/me/x/target/release/mytool serve --stdio").summary == "mytool serve --stdio")
    }

    /// npm is `#!/usr/bin/env node`; launched from Finder, the app's PATH has no node.
    @Test func scriptsFindTheInterpreterNextToThem() throws {
        let f = try Fixture()
        let interp = try f.file("bin/smd-fake-node", text: "#!/bin/sh\necho interpreter-ran\n")
        let tool = try f.file("bin/tool", text: "#!/usr/bin/env smd-fake-node\n")
        for p in [interp, tool] { chmod(p, 0o755) }
        #expect(!Shell.searchDirs.contains(f.path("bin")))
        let r = Shell.run([tool])
        #expect(r.ok, "\(r.stderr)")
        #expect(r.stdout.contains("interpreter-ran"))
    }
}

@Suite struct AppTests {
    /// An app bundle with an Info.plist and a binary big enough to show in the index.
    func app(_ f: Fixture, _ rel: String, id: String, name: String? = nil) throws {
        var plist = ["CFBundleIdentifier": id]
        if let name { plist["CFBundleName"] = name }
        let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
        try f.file(rel + "/Contents/Info.plist", text: String(decoding: data, as: UTF8.self))
        try f.file(rel + "/Contents/MacOS/bin", mb: 2)
    }

    func paths(_ a: ReclaimAction) -> Set<String> { Set(Executor.paths(a)) }

    @Test func appsAndTheirData() throws {
        let f = try Fixture()
        try app(f, "Applications/Foo.app", id: "com.example.foo")
        try app(f, "Applications/Foo Pro.app", id: "com.example.foo.pro")      // extends Foo's id: gets its own data
        try app(f, "Applications/Vendor/Baz.app", id: "org.other.baz")          // a vendor folder
        try app(f, "Applications/Utilities/Qux.app", id: "com.example.qux")     // left out
        try app(f, "Applications/SuckMyDisk.app", id: "com.kadaliao.SuckMyDisk")
        #expect(symlink(f.path("Applications/Foo.app"), f.path("Applications/Link.app")) == 0)
        let lib = "Library/"
        try f.file(lib + "Caches/com.example.foo/blob", mb: 2)
        try f.file(lib + "Caches/com.example.foo.ShipIt/update", mb: 1)
        try f.file(lib + "Caches/com.example.foo.pro/blob", mb: 1)
        try f.file(lib + "Caches/com.example/shared", mb: 1)                     // the vendor's, not Foo's
        try f.file(lib + "Logs/Foo/today.log", text: "log")
        try f.file(lib + "Saved Application State/com.example.foo.savedState/windows.plist", text: "w")
        try f.file(lib + "Application Support/Foo/Cache/data_0", mb: 1)
        try f.file(lib + "Application Support/Foo/notes.db", mb: 1)
        try f.file(lib + "Application Support/Code/settings.json", text: "{}")   // too generic for anyone
        try f.file(lib + "Containers/com.example.foo.Extension/Data/Library/Caches/x", mb: 1)
        try f.file(lib + "Group Containers/ABCDE12345.com.example.foo/shared.db", text: "db")
        try f.file(lib + "Preferences/com.example.foo.plist", text: "p")
        try f.file(lib + "Preferences/com.example.plist", text: "p")
        try f.file("Caskroom/foo/.metadata/INSTALL_RECEIPT.json", text: #"{"uninstall_artifacts":[{"app":["Foo.app"]}]}"#)
        try f.file("System/com.example.foo.helper.plist", text: "")
        try f.file("System/org.other.daemon.plist", text: "")                    // Baz's developer has no other app here
        try f.file("System/com.example.updater.plist", text: "")                 // shared by two apps' developer: nobody's

        let ctx = RecognizeContext(tree: f.scan(), activity: ActivityIndex())
        let things = AppRecognizer.recognize(ctx, appFolders: [f.path("Applications")], library: f.path("Library"),
                                             systemFolders: [f.path("System")], caskrooms: [f.path("Caskroom")])
        #expect(Set(things.map(\.title)) == ["Foo", "Foo Pro", "Baz"])
        #expect(things.allSatisfy { $0.kind == .app && $0.items.allSatisfy { !$0.preselected } })

        let foo = try #require(things.first { $0.title == "Foo" })
        let uninstall = try #require(foo.items.first)
        #expect(uninstall.tier == .yours && uninstall.action.isTrashOnly && uninstall.app == f.path("Applications/Foo.app"))
        let l = f.path(lib)
        #expect(paths(uninstall.action) == [f.path("Applications/Foo.app"), l + "Caches/com.example.foo", l + "Caches/com.example.foo.ShipIt",
                                             l + "Logs/Foo", l + "Saved Application State/com.example.foo.savedState",
                                             l + "Application Support/Foo", l + "Containers/com.example.foo.Extension",
                                             l + "Group Containers/ABCDE12345.com.example.foo", l + "Preferences/com.example.foo.plist"])
        if case .compound(let acts) = uninstall.action, case .trash(let first) = acts.first {
            #expect(first == f.path("Applications/Foo.app"))   // the app goes first: if it can't move, nothing else does
        } else { Issue.record("uninstall is a list of moves to the Trash") }
        let caches = try #require(foo.items.last)
        #expect(caches.tier == .regenerable && uninstall.covers == [caches.id])
        #expect(paths(caches.action) == [l + "Caches/com.example.foo", l + "Caches/com.example.foo.ShipIt", l + "Logs/Foo",
                                          l + "Saved Application State/com.example.foo.savedState", l + "Application Support/Foo/Cache",
                                          l + "Containers/com.example.foo.Extension/Data/Library/Caches"])
        #expect(uninstall.warnings.contains { $0.contains("brew uninstall --cask foo") } && uninstall.restore == "brew install --cask foo")
        #expect(uninstall.warnings.contains { $0.contains("com.example.foo.helper.plist") && !$0.contains("updater") })
        #expect(foo.bytes >= 8_000_000 && foo.reclaimable == uninstall.estimate)

        let pro = try #require(things.first { $0.title == "Foo Pro" })
        #expect(paths(pro.items[0].action) == [f.path("Applications/Foo Pro.app"), l + "Caches/com.example.foo.pro"])
        let baz = try #require(things.first { $0.title == "Baz" })
        #expect(baz.items.count == 1)   // no caches to offer
        #expect(baz.items[0].warnings.contains { $0.contains("org.other.daemon.plist") })
    }

    /// Nothing of a running app is touched; quit, its caches go, the app stays.
    @Test func runningAppsAreLeftAlone() throws {
        let f = try Fixture()
        let bundle = f.path("Apps/Runner.app")
        try app(f, "Apps/Runner.app", id: "com.example.runner")
        try f.file("Library/Caches/com.example.runner/blob", mb: 1)
        let caches = ReclaimItem(id: "c", label: "caches", path: nil, bytes: 1, tier: .regenerable,
                                 action: .deleteAll(paths: [f.path("Library/Caches/com.example.runner"), f.path("Library/Logs/gone")]),
                                 reason: "", preselected: false, app: bundle)
        let runner = try f.runningProgram(using: "Apps/Runner.app/Contents/Resources/helper")
        let o = Executor(store: nil, log: { _ in }).run([caches])[0]
        runner.terminate()
        runner.waitUntilExit()
        #expect(o.status == .skipped && o.message.contains("Runner") && o.message.contains("PID \(runner.processIdentifier)"))
        #expect(FileManager.default.fileExists(atPath: f.path("Library/Caches/com.example.runner/blob")))
        // A copy macOS runs from elsewhere (App Translocation) counts too.
        let moved = [Guards.Program(pid: 9, command: "/private/var/folders/x/AppTranslocation/ABC/d/Runner.app/Contents/MacOS/Runner")]
        #expect(Guards.program(inApp: bundle, in: moved)?.pid == 9)

        // Changed just now: goes, and the folder that vanished meanwhile doesn't stop it.
        let done = Executor(store: nil, log: { _ in }).run([caches])[0]
        #expect(done.status == .done, "\(done.message)")
        #expect(!FileManager.default.fileExists(atPath: f.path("Library/Caches/com.example.runner")))
        #expect(FileManager.default.fileExists(atPath: bundle + "/Contents/MacOS/bin"))
    }

    /// An app that was removed since the scan is reported, and its data stays.
    @Test func anAppThatIsGoneIsReported() throws {
        let f = try Fixture()
        let bundle = f.path("Apps/Fresh.app")
        try app(f, "Apps/Fresh.app", id: "com.example.fresh")
        try f.file("Library/Application Support/Fresh/state.db", mb: 1)
        // A delete stands in for the Trash here, so the test leaves nothing in your Trash.
        let item = ReclaimItem(id: "u", label: "data", path: bundle, bytes: 1, tier: .yours,
                               action: .deleteAll(paths: [f.path("Library/Application Support/Fresh")]),
                               reason: "", preselected: false, app: bundle)
        #expect(Executor(store: nil, log: { _ in }).run([item])[0].status == .done)
        // The app itself gone: reported, not quietly half-done.
        try FileManager.default.removeItem(atPath: bundle)
        try f.file("Library/Application Support/Fresh/state.db", mb: 1)
        let gone = Executor(store: nil, log: { _ in }).run([item])[0]
        #expect(gone.status == .skipped)
        #expect(FileManager.default.fileExists(atPath: f.path("Library/Application Support/Fresh/state.db")))
    }

    @Test func sharedFoldersAreProtected() {
        let h = NSHomeDirectory()
        for p in ["/Applications", h + "/Applications", h + "/Library/Caches", h + "/Library/Containers",
                  h + "/Library/Application Support/", "/Library/LaunchDaemons/com.x.plist", "/Applications/Utilities/Terminal.app"] {
            #expect(Guards.isDenied(p), "\(p)")
        }
        #expect(!Guards.isDenied(h + "/Library/Caches/com.example.foo"))
        #expect(!Guards.isDenied("/Applications/Foo.app"))
        #expect(ReclaimAction.compound(actions: [.trash(path: "/a"), .trash(path: "/b")]).isTrashOnly)
        #expect(!ReclaimAction.compound(actions: [.trash(path: "/a"), .delete(path: "/b")]).isTrashOnly)
    }

    /// The app rewrites a saved report whose language isn't the one it now shows.
    @Test func reportsRememberTheirLanguage() throws {
        let enc = JSONEncoder(), dec = JSONDecoder()
        let r = Report(createdAt: Date(), volumeTotal: 1, volumeFree: 1, scanned: 0, things: [])
        #expect(r.language == Fmt.language)
        #expect(try dec.decode(Report.self, from: enc.encode(r)).language == Fmt.language)
        // Reports saved before the tag existed still load, with no language.
        var old = try JSONSerialization.jsonObject(with: enc.encode(r)) as! [String: Any]
        old["language"] = nil
        let loaded = try dec.decode(Report.self, from: JSONSerialization.data(withJSONObject: old))
        #expect(loaded.language == nil)
    }
}
