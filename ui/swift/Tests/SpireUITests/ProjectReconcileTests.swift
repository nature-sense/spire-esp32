import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that records what the bridge sends and answers with one scripted reply.
private final class ImportRecordingBackend: UIBackend, @unchecked Sendable {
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

/// The startup check's rule for one project: a record can outlive its files, and files can outlive
/// their graph. The first is an orphan record — the only thing the check deletes, and it deletes a
/// record, not user data. The second is a project to import from its files, never to delete.
@Test("A record that outlives its files is an orphan; files that outlive their graph are imported")
func reconcileClassifiesRecordAndDirectoryDrift() {
    #expect(
        ProjectReconcile.classify(directoryExists: false, graphExists: false) == .orphanRecord
    )
    #expect(
        ProjectReconcile.classify(directoryExists: false, graphExists: true) == .orphanRecord,
        "the directory check decides first: no files is always an orphan record"
    )
    #expect(
        ProjectReconcile.classify(directoryExists: true, graphExists: false) == .needsImport
    )
    #expect(ProjectReconcile.classify(directoryExists: true, graphExists: true) == .healthy)
}

/// The plan splits a recent list into the three outcomes without touching the disk, so the driver
/// only has to act on each bucket.
@Test("The reconcile plan sorts entries into drops, imports and healthy")
func reconcilePlanSplitsEntriesByDiskState() {
    let now = Date()
    let healthy = RecentProject(path: "/p/healthy", name: "healthy", lastOpened: now)
    let importMe = RecentProject(path: "/p/import", name: "import", lastOpened: now)
    let orphan = RecentProject(path: "/p/orphan", name: "orphan", lastOpened: now)
    let states: [String: (directory: Bool, graph: Bool)] = [
        healthy.path: (true, true),
        importMe.path: (true, false),
        orphan.path: (false, false),
    ]

    let plan = ProjectReconcile.plan([healthy, importMe, orphan]) { path in
        states[path] ?? (false, false)
    }

    #expect(plan.healthy == [healthy])
    #expect(plan.imports == [importMe])
    #expect(plan.orphanRecords == [orphan])
}

/// The driver forgets the orphan records, asks for one rebuild per graph-less directory, and counts
/// only the rebuilds that landed — a refusal stays in the list for the next startup to try again.
@Test("The reconcile driver drops orphan records and counts only the rebuilds that landed")
func reconcileDriverDropsRecordsAndCountsRebuilds() async {
    let now = Date()
    let healthy = RecentProject(path: "/p/healthy", name: "healthy", lastOpened: now)
    let refused = RecentProject(path: "/p/refused", name: "refused", lastOpened: now)
    let rebuilt = RecentProject(path: "/p/rebuilt", name: "rebuilt", lastOpened: now)
    let orphan = RecentProject(path: "/p/orphan", name: "orphan", lastOpened: now)
    let states: [String: (directory: Bool, graph: Bool)] = [
        healthy.path: (true, true),
        refused.path: (true, false),
        rebuilt.path: (true, false),
        orphan.path: (false, false),
    ]
    var dropped: [String] = []
    var asked: [String] = []

    let outcome = await ProjectReconcile.reconcile(
        [healthy, refused, rebuilt, orphan],
        exists: { states[$0] ?? (false, false) },
        drop: { dropped.append($0.path) },
        rebuild: { entry in
            asked.append(entry.path)
            return entry.path == rebuilt.path
        }
    )

    #expect(dropped == [orphan.path], "only the record whose files are gone is forgotten")
    #expect(
        asked == [refused.path, rebuilt.path],
        "every graph-less directory is asked about once; the healthy one is not"
    )
    #expect(outcome == ReconcileOutcome(droppedRecords: 1, imported: 1))
}

/// The welcome screen's notice is the import count: absent when nothing was rebuilt, and a
/// singular/plural that reads as one sentence.
@Test("The reconcile notice names the import count, or is absent when nothing was rebuilt")
func reconcileNoticeNamesTheImportCount() {
    #expect(ProjectReconcile.notice(imported: 0) == nil)
    #expect(ProjectReconcile.notice(imported: 1) == "Imported 1 project")
    #expect(ProjectReconcile.notice(imported: 7) == "Imported 7 projects")
}

/// Importing is a request to the core, like deleting: the envelope is `project/import { root }` and
/// the answer is the analysis of the directory the core rebuilt the graph for.
@Test("Importing a project sends project/import and returns the analysis")
func importProjectSendsTheImportRPCAndReturnsAnalysis() async throws {
    let root = "/tmp/spire-import-test-\(UUID().uuidString)"
    let reply = Data(
        #"{"name":"blink","root":"\#(root)","languages":{},"buildSystems":[],"architecture":"","subprojects":[]}"#.utf8
    )
    let backend = ImportRecordingBackend(reply: reply)
    let bridge = SpireBridge(backend: backend)

    let info = await bridge.importProject(root: root)

    let request = try #require(
        backend.requests.first { ($0["method"] as? String) == "project/import" },
        "the bridge asked the core to import the project"
    )
    let params = try #require(request["params"] as? [String: Any])
    #expect(params["root"] as? String == root)
    let decoded = try #require(info, "the import answered with an analysis")
    #expect(decoded.name == "blink")
    #expect(decoded.root == root)
    #expect(bridge.projectRoot == nil, "import does not open the project")
}

/// A refusal is the core's answer (`error`): the import returns nil and leaves the open state alone,
/// so the next startup check can try again once the directory is back.
@Test("A refused import answers nil and leaves the open state alone")
func refusedImportAnswersNil() async throws {
    let root = "/tmp/spire-import-refused-\(UUID().uuidString)"
    let backend = ImportRecordingBackend(
        reply: Data(#"{"error":"No project directory to import"}"#.utf8)
    )
    let bridge = SpireBridge(backend: backend)

    let info = await bridge.importProject(root: root)

    #expect(info == nil)
    #expect(bridge.projectRoot == nil)
    #expect(
        backend.requests.contains { ($0["method"] as? String) == "project/import" },
        "the bridge still asked the core"
    )
}
