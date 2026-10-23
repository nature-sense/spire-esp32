import SwiftUI
import AppKit

/// Opens a help document in a floating window — the app's document portal, beside `TerminalPortal`
/// and `SpecDesignPortal`.
///
/// A popup rather than a pane: help is read *about* the screen underneath, so it must not replace
/// it. A floating window is also the container a document wants — resizable, scrollable, and it
/// stays open while the screens behind it are used.
enum HelpPortal {
    /// The windows currently open. A second click on the same "?" brings its document forward
    /// instead of stacking an identical copy; closing one drops it from this list.
    private static var windows: [NSWindow] = []

    @MainActor
    static func open(_ topic: HelpTopic, theme: AppTheme) {
        if let existing = windows.first(where: { $0.title == topic.title }) {
            existing.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }

        let size = NSSize(width: 640, height: 620)
        let w = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered, defer: false
        )
        w.title = topic.title
        w.isReleasedWhenClosed = false
        w.contentViewController = NSHostingController(
            rootView: HelpDocumentView(topic: topic).environment(theme)
        )
        w.setContentSize(size)
        if let m = NSApp.mainWindow?.frame {
            w.setFrameOrigin(NSPoint(x: m.midX - size.width / 2, y: m.midY - size.height / 2))
        } else {
            w.center()
        }
        w.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        windows.append(w)
        NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: w, queue: .main
        ) { _ in
            windows.removeAll { $0 === w }
        }
    }
}

/// The "?" that opens a help document.
///
/// Quiet chrome with no fill: it sits in a card's header or in the screen's header, and must not
/// compete with the card's title or the pane's actions.
struct HelpButton: View {
    @Environment(AppTheme.self) private var theme

    private let topic: HelpTopic
    private let tooltip: String?

    init(topic: HelpTopic, tooltip: String? = nil) {
        self.topic = topic
        self.tooltip = tooltip
    }

    var body: some View {
        Button {
            HelpPortal.open(topic, theme: theme)
        } label: {
            Image(systemName: "questionmark.circle")
                .foregroundStyle(theme.textSecondary)
        }
        .buttonStyle(QuietButtonStyle())
        .help(tooltip ?? "About \(topic.title)")
        .accessibilityLabel("Help: \(topic.title)")
    }
}

/// The document itself: markdown in a scroll view, on the app's background.
private struct HelpDocumentView: View {
    @Environment(AppTheme.self) private var theme

    let topic: HelpTopic

    var body: some View {
        ScrollView {
            MarkdownText(topic.markdown)
                .textSelection(.enabled)
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minWidth: 460, minHeight: 360)
        .background(theme.background)
        // Hosted outside the main scene, so it does not inherit the app's appearance modifier:
        // without this the document would take its colours from one theme and its system chrome
        // (scroll bars, text selection) from another — the same reason `SpecDesignView` sets it.
        .preferredColorScheme(theme.colorScheme)
    }
}
