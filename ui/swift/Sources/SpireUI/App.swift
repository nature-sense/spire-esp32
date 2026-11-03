import SwiftUI
import AppKit

// MARK: - Menu command notifications
//
// SwiftUI `.commands` closures execute in the Scene/App context, where
// `@Observable` changes do NOT reliably invalidate views that read the same
// object (the file picker opens, but mutations to SpireBridge.shared don't
// re-render ContentView). The reliable pattern: commands post notifications,
// and ContentView — running INSIDE the SwiftUI observation cycle — handles
// them by calling methods on its `@Environment(SpireBridge.self)` bridge.

enum MenuCommand {
    static let newProject = Notification.Name("SpireApp.menu.newProject")
    static let openProject = Notification.Name("SpireApp.menu.openProject")
    /// Close the open project in place and return to the welcome screen (no window close).
    static let closeProject = Notification.Name("SpireApp.menu.closeProject")
    static let refreshProject = Notification.Name("SpireApp.menu.refreshProject")
    static let toggleChat = Notification.Name("SpireApp.menu.toggleChat")
    static let showSettings = Notification.Name("SpireApp.menu.showSettings")
    static let designSpec = Notification.Name("SpireApp.menu.designSpec")
}

/// The window is the app: when the last window closes, the app quits.
///
/// This is why "New Window" could be dropped from the File menu — there is never a windowless
/// process to reopen. It is also the precise signal for the job: `applicationShouldTerminate…`
/// is asked only when the last window *actually* closes, whereas a view's `onDisappear` can fire
/// while the window is still there (scene rebuilds), which must not quit the app.
final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}

@main
struct SpireApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @State private var bridge = SpireBridge.shared
    @State private var theme = AppTheme()

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environment(bridge)
                .environment(theme)
                .environment(\.sizeCategory, theme.textScale)
                .tint(theme.accent)
                .frame(minWidth: 1000, minHeight: 700)
                .onAppear {
                    // NSApp cannot be used at App struct init() time (it's nil
                    // before the application singleton is created). Activate here
                    // after the window appears, so text fields + open panels
                    // accept keyboard input even when launched from a terminal.
                    DispatchQueue.main.async {
                        NSApp.setActivationPolicy(.regular)
                        NSApp.activate(ignoringOtherApps: true)
                        theme.applyWindowAppearance()
                    }
                }
                .onChange(of: theme.effectiveTier) { _, _ in
                    theme.applyWindowAppearance()
                }
                .preferredColorScheme(theme.colorScheme)
        }
        .windowStyle(.titleBar)
        .windowToolbarStyle(.unifiedCompact)
        .windowResizability(.contentSize)
        .commands {
            // ── App menu ──
            CommandGroup(replacing: .appSettings) {
                Button("Settings…") {
                    NotificationCenter.default.post(name: MenuCommand.showSettings, object: nil)
                }
                .keyboardShortcut(",", modifiers: .command)
            }

            // ── File menu ──
            // "New Window" (Cmd-N) is removed. The window is the app: closing it (Cmd-W) quits, so
            // a second window would only have been a way to get a fresh welcome screen — which
            // "Close Project" now does in place, inside the same window.
            CommandGroup(replacing: .newItem) {
                Button("Close Project") {
                    NotificationCenter.default.post(name: MenuCommand.closeProject, object: nil)
                }
                .keyboardShortcut("w", modifiers: [.command, .shift])
            }

            // ── View menu ──
            CommandGroup(after: .toolbar) {
                Button("Refresh Project") {
                    NotificationCenter.default.post(name: MenuCommand.refreshProject, object: nil)
                }
                .keyboardShortcut("r", modifiers: .command)

                Button("Toggle Chat") {
                    NotificationCenter.default.post(name: MenuCommand.toggleChat, object: nil)
                }
                .keyboardShortcut("c", modifiers: [.command, .shift])

                Button("Design AppSpec…") {
                    NotificationCenter.default.post(name: MenuCommand.designSpec, object: nil)
                }
                .keyboardShortcut("d", modifiers: [.command, .shift])
                .help("Open the free-form AppSpec design session for the current project")

                Divider()

                // ── Theme submenu ──
                Picker("Appearance", selection: Binding(
                    get: { theme.tier },
                    set: { theme.tier = $0 }
                )) {
                    ForEach(AppTheme.Tier.allCases) { tier in
                        Label(tier.displayName, systemImage: tier.systemImage)
                            .tag(tier)
                    }
                }
            }
        }
    }
}