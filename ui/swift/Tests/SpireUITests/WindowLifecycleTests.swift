import Testing
import AppKit
@testable import SpireUI

/// The window is the app: closing it quits.
///
/// "New Window" is gone from the File menu, so a process that outlived its window would be
/// unreachable — no menu item to open another one, and nothing in the app that recreates the scene.
/// The last window closing therefore has to end the process.
///
/// It is pinned on `applicationShouldTerminateAfterLastWindowClosed` rather than on a view's
/// `onDisappear` because only the former means *the window closed*: `onDisappear` also fires when
/// the scene is rebuilt while the window stays, and quitting on that killed the app moments after
/// launch.
@Test("Closing the last window terminates the app")
@MainActor
func closingTheLastWindowTerminatesTheApp() {
    #expect(AppDelegate().applicationShouldTerminateAfterLastWindowClosed(NSApplication.shared),
            "a windowless SpireUI would have no way back to a window")
}
