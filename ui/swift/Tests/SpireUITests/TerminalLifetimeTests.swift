import Testing
import AppKit
import SwiftUI
import SwiftTerm
@testable import SpireUI

/// A terminal window owns the process it starts, and closing it ends that process.
///
/// `TerminalPortal.present` keeps a closed window alive on purpose (`isReleasedWhenClosed = false`,
/// so a view is never deallocated under its own delegate), and a live view means a live PTY — which
/// is right until the window closes: an `idf.py monitor` left running holds the board's serial port
/// open, and the next Monitor, or a flash, fails with `Resource temporarily unavailable`. The same
/// leak applies to the rail's login shell.
@Suite("Terminal window lifetime")
struct TerminalLifetimeTests {
    @Test("Closing a terminal window ends the process it started")
    @MainActor
    func closingTerminalWindowEndsItsProcess() async throws {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 200),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        // Exactly what `TerminalPortal.present` does: the window outlives its close.
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(
            // Qualified: SwiftTerm exports a `TerminalView` of its own.
            rootView: SpireUI.TerminalView(program: "/bin/sleep", args: ["300"], cwd: NSTemporaryDirectory())
        )
        window.layoutIfNeeded()

        let terminal = try #require(Self.terminal(in: window.contentView), "the terminal view is in the window")
        let pid = terminal.process.shellPid
        #expect(pid > 0, "the window started its child")

        window.close()

        #expect(await Self.waitForExit(of: pid),
                "closing the window must end the child — a surviving one still holds the serial port")
    }

    /// The `LocalProcessTerminalView` SwiftUI built inside the hosting view, wherever the hosting
    /// view chose to put it.
    @MainActor
    private static func terminal(in view: NSView?) -> LocalProcessTerminalView? {
        guard let view else { return nil }
        if let term = view as? LocalProcessTerminalView { return term }
        for subview in view.subviews {
            if let term = terminal(in: subview) { return term }
        }
        return nil
    }

    /// Polls until the child is gone: `kill(pid, 0)` succeeds for a zombie too, so a child that was
    /// signalled but never reaped fails this, which is the point.
    private static func waitForExit(of pid: pid_t, timeout: TimeInterval = 3) async -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if kill(pid, 0) == -1, errno == ESRCH { return true }
            try? await Task.sleep(nanoseconds: 50_000_000)
        }
        return false
    }
}
