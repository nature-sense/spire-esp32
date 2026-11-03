import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that is never asked anything: `closeProject()` is pure bridge state, so the
/// backend exists only so a bridge can be built without loading the Rust dylib.
private final class IdleBackend: UIBackend, @unchecked Sendable {
    func send(_ data: Data) async throws -> Data { Data() }
    func waitForEvent(timeoutMs: UInt32) -> String? { nil }
    func drainBuildEvents() -> String? { nil }
    func waitForBuildEvent(timeoutMs: UInt32) -> String? { nil }
}

/// Closing a project is the Project-world counterpart of opening one: the window stays, the
/// project state is cleared, and the window is moved back to the world where the welcome screen
/// lives.
///
/// The regression this pins is the old way of closing — closing the window and opening a new one —
/// which left the singleton in the project it had already left, so a fresh window had to be told
/// what not to show. `closeProject()` now leaves exactly the state a window that never opened
/// anything would have.
@Test("Closing a project returns the window to the welcome screen")
func closeProjectReturnsToWelcome() {
    let sub = SubprojectInfo(
        name: "blink",
        kind: .project,
        buildSystem: "idf.py",
        path: "",
        language: "C++",
        structure: "embedded_app"
    )
    let project = ProjectInfo(
        name: "blink",
        root: "/tmp/blink",
        languages: ["C++": 3],
        buildSystems: ["idf.py"],
        architecture: "esp32s3",
        subprojects: [sub],
        fileTree: nil
    )

    let bridge = SpireBridge(backend: IdleBackend())
    bridge.state = .idle(project)
    bridge.workspace = .foundation
    bridge.projectRoot = project.root
    bridge.selectedSubproject = sub
    bridge.selectedBuildTarget = "esp32s3"
    bridge.messages = [
        ChatMessage(id: "1", role: .assistant, content: "hello", timestamp: Date())
    ]
    bridge.activePlan = PlanStatusResult(
        planId: "p1",
        goal: "blink",
        status: "running",
        intentName: nil,
        steps: [],
        totalSteps: 1,
        completedSteps: 0,
        failedSteps: 0
    )
    bridge.planVisible = true
    bridge.buildEvents = [
        SpireBridge.BuildEventLine(line: "Compiling…", level: "info")
    ]
    bridge.buildRunning = true

    bridge.closeProject()

    var unconnected = false
    if case .unconnected = bridge.state { unconnected = true }
    #expect(unconnected, "closing a project leaves the welcome state")
    #expect(bridge.workspace == .project,
            "closing returns the window to the world the welcome screen lives in")
    #expect(bridge.projectRoot == nil)
    #expect(bridge.selectedSubproject == nil)
    #expect(bridge.selectedBuildTarget == nil)
    #expect(bridge.messages.isEmpty)
    #expect(bridge.activePlan == nil)
    #expect(!bridge.planVisible)
    #expect(bridge.buildEvents.isEmpty)
    #expect(!bridge.buildRunning)
}
