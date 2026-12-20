import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that records what the bridge sends and answers with one scripted reply.
private final class RecordingBackend: UIBackend, @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [[String: Any]] = []
    private let reply: Data

    init(reply: Data) { self.reply = reply }

    var requests: [[String: Any]] {
        lock.withLock { recorded }
    }

    func send(_ data: Data) async throws -> Data {
        if let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            lock.withLock { recorded.append(obj) }
        }
        return reply
    }

    func waitForEvent(timeoutMs: UInt32) -> String? { nil }
    func drainBuildEvents() -> String? { nil }
    func waitForBuildEvent(timeoutMs: UInt32) -> String? { nil }
}

/// Deleting a project is a request to the core, not a host-side `rm`: the core owns the project's
/// store (`<root>/.spire/data`, inside the project directory) and the guards that refuse the shared
/// stores. Deleting is one act — the graph lives inside the project, so removing the directory takes
/// the graph and the files together. The bridge's job is the envelope — `project/delete { root }` —
/// and, once the core has answered, moving the window off a project that is no longer on disk.
@Test("Deleting a project sends project/delete and closes the open project")
func deleteProjectSendsTheDeleteRPCAndClosesTheOpenProject() async throws {
    let root = "/tmp/spire-delete-test-\(UUID().uuidString)"
    let reply = Data(
        #"{"deleted":true,"root":"\#(root)","removed":["\#(root)"]}"#.utf8
    )
    let backend = RecordingBackend(reply: reply)
    let bridge = SpireBridge(backend: backend)
    bridge.projectRoot = root

    // The success path forgets the recent entry; keep the developer's own list intact around it.
    let recentsURL = RecentProject.storageURL()
    let before = try? Data(contentsOf: recentsURL)
    defer {
        if let before {
            try? before.write(to: recentsURL)
        } else {
            try? FileManager.default.removeItem(at: recentsURL)
        }
    }

    await bridge.deleteProject(root: root)

    let request = try #require(
        backend.requests.first { ($0["method"] as? String) == "project/delete" },
        "the bridge asked the core to delete the project"
    )
    let params = try #require(request["params"] as? [String: Any])
    #expect(params["root"] as? String == root)
    #expect(params["files"] == nil, "delete is one step — there is no separate files half")

    #expect(bridge.projectRoot == nil, "deleting the open project returns to the welcome screen")
    var unconnected = false
    if case .unconnected = bridge.state { unconnected = true }
    #expect(unconnected)
}

/// A refusal is the core's answer (`error`), and it leaves the recent list alone so the entry can
/// be retried — the bridge must not close the project or forget it on a refusal.
@Test("A refused delete leaves the recent list and open project alone")
func refusedDeleteLeavesTheListAlone() async throws {
    let root = "/tmp/spire-refused-\(UUID().uuidString)"
    let backend = RecordingBackend(
        reply: Data(#"{"error":"Refusing to delete the filesystem root"}"#.utf8)
    )
    let bridge = SpireBridge(backend: backend)
    let entry = RecentProject(path: root, name: "blink", lastOpened: Date())
    bridge.recentProjects = [entry]
    bridge.projectRoot = root

    await bridge.deleteProject(root: root)

    #expect(bridge.recentProjects == [entry], "the entry stays for a retry")
    #expect(bridge.projectRoot == root, "nothing was deleted, so nothing was closed")
}
