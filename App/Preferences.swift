import AppKit
import DiskIndex

/// Light, dark, or whatever the system uses. Applies to every window at once.
enum Appearance: String, CaseIterable, Identifiable {
    case system, light, dark

    static let key = "appearance"

    var id: Self { self }

    var title: String {
        switch self {
        case .system: L("跟随系统", "System")
        case .light: L("浅色", "Light")
        case .dark: L("深色", "Dark")
        }
    }

    static var saved: Appearance {
        UserDefaults.standard.string(forKey: key).flatMap(Appearance.init) ?? .system
    }

    @MainActor static func apply(_ a: Appearance = saved) {
        NSApp.appearance = switch a {
        case .system: nil
        case .light: NSAppearance(named: .aqua)
        case .dark: NSAppearance(named: .darkAqua)
        }
    }
}

/// The app's language. macOS reads a per-app choice from `AppleLanguages` in the app's own
/// preferences at launch (System Settings → Language & Region → Applications writes the same key),
/// so a change shows after the app reopens. The `smd` command keeps following the system.
enum Language: String, CaseIterable, Identifiable {
    case system, zh, en

    private static let key = "AppleLanguages"

    var id: Self { self }

    var title: String {
        switch self {
        case .system: L("跟随系统", "System")
        case .zh: "简体中文"
        case .en: "English"
        }
    }

    static var saved: Language {
        let mine = UserDefaults.standard.persistentDomain(forName: Bundle.main.bundleIdentifier ?? "")?[key]
        guard let first = (mine as? [String])?.first else { return .system }
        return first.hasPrefix("zh") ? .zh : .en
    }

    static func save(_ l: Language) {
        switch l {
        case .system: UserDefaults.standard.removeObject(forKey: key)
        case .zh: UserDefaults.standard.set(["zh-Hans"], forKey: key)
        case .en: UserDefaults.standard.set(["en"], forKey: key)
        }
    }

    /// Whether the app shows Chinese once it reopens with this choice.
    var isChinese: Bool {
        switch self {
        case .zh: return true
        case .en: return false
        case .system:
            let system = UserDefaults.standard.persistentDomain(forName: UserDefaults.globalDomain)?[Self.key]
            return ((system as? [String])?.first ?? "en").hasPrefix("zh")
        }
    }
}

/// Whether SuckMyDisk keeps a Dock icon while it lives only in the menu bar.
///
/// macOS keeps a regular app's Dock icon even when every window is minimized or closed, and
/// this app already has a menu bar item. Switching the activation policy to `.accessory`
/// while no ordinary window is on screen removes the Dock icon; switching back to `.regular`
/// when one returns puts it back. The choice is stored, so it survives a relaunch.
@MainActor
enum DockIcon {
    static let key = "hideDockIconWhenMinimized"

    static var enabled: Bool { UserDefaults.standard.bool(forKey: key) }

    private static var installed = false

    /// Watch window state once, at launch. Does not settle the policy yet: at that point the
    /// main window may not exist, and hiding for it would flash the icon out and back.
    static func install() {
        guard !installed else { return }
        installed = true
        let center = NotificationCenter.default
        // Activation can arrive before the scene creates or finally hides its window (a
        // `--hidden` launch opened through LaunchServices, for example). Settle once more
        // shortly after, when the window list is stable.
        center.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
                MainActor.assumeIsolated { evaluate() }
            }
        }
        for name in [NSWindow.didMiniaturizeNotification,
                     NSWindow.didDeminiaturizeNotification,
                     NSWindow.willCloseNotification,
                     NSWindow.didBecomeKeyNotification,
                     NSWindow.didBecomeMainNotification,
                     NSWindow.didEnterFullScreenNotification,
                     NSWindow.didExitFullScreenNotification] {
            center.addObserver(forName: name, object: nil, queue: .main) { _ in
                // `willClose` runs before the window leaves the list; settle on the next turn.
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { evaluate() }
                }
            }
        }
    }

    /// Hide the Dock icon only when the switch is on and no ordinary window is on screen.
    static func evaluate() {
        guard installed else { return }
        let windows: [NSWindow] = NSApp.windows
        let onScreen = windows.contains { (w: NSWindow) in
            !(w is NSPanel) && w.canBecomeKey && w.isVisible && !w.isMiniaturized
        }
        apply(hidden: enabled && !onScreen)
    }

    private static func apply(hidden want: Bool) {
        let target: NSApplication.ActivationPolicy = want ? .accessory : .regular
        // Compare against what AppKit has now, not what we last asked for: `setActivationPolicy`
        // can fail, and the next window event must retry instead of skipping the switch.
        guard NSApp.activationPolicy() != target else { return }
        NSApp.setActivationPolicy(target)
    }
}
