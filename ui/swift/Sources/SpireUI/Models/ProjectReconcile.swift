import Foundation

/// What a startup sanity check makes of one recent project, from what is on disk.
enum ProjectHealth: Equatable {
    /// The files and the graph (`<root>/.spire`) are both there.
    case healthy
    /// The recent list still names a project whose directory is gone — an orphan record to forget.
    case orphanRecord
    /// The directory is there but its graph is gone — a project to import from its files.
    case needsImport
}

/// The reconciliation the startup check will perform, split by what each entry needs.
struct ReconcilePlan: Equatable {
    /// Records to forget: the files they name are gone.
    let orphanRecords: [RecentProject]
    /// Directories to import: the files are there but the graph (`<root>/.spire`) is gone.
    let imports: [RecentProject]
    /// Entries whose files and graph are both there.
    let healthy: [RecentProject]
}

/// What the startup driver did: the records it forgot and the projects it imported.
struct ReconcileOutcome: Equatable {
    /// Records dropped because the files they name are gone.
    let droppedRecords: Int
    /// Projects whose graph was rebuilt from their files.
    let imported: Int
}

/// The startup sanity check's rule, kept pure so it can be tested without touching the disk.
///
/// Each project's graph is its own store inside the project directory (`<root>/.spire`), so the
/// registry and the disk can drift apart in exactly two ways: a record can outlive its files, and
/// files can outlive their graph. The first is an orphan record — the only thing the check deletes,
/// and it deletes a record, not user data. The second is a project whose graph can be rebuilt from
/// its files — so it is imported, never deleted.
enum ProjectReconcile {
    static func classify(directoryExists: Bool, graphExists: Bool) -> ProjectHealth {
        if !directoryExists { return .orphanRecord }
        if !graphExists { return .needsImport }
        return .healthy
    }

    /// Sort `entries` into the three outcomes, given each entry's disk state.
    static func plan(
        _ entries: [RecentProject],
        exists: (String) -> (directory: Bool, graph: Bool)
    ) -> ReconcilePlan {
        var orphanRecords: [RecentProject] = []
        var imports: [RecentProject] = []
        var healthy: [RecentProject] = []
        for entry in entries {
            let state = exists(entry.path)
            switch classify(directoryExists: state.directory, graphExists: state.graph) {
            case .healthy: healthy.append(entry)
            case .orphanRecord: orphanRecords.append(entry)
            case .needsImport: imports.append(entry)
            }
        }
        return ReconcilePlan(orphanRecords: orphanRecords, imports: imports, healthy: healthy)
    }

    /// Act on the plan: forget the orphan records, then import the directories whose graph is gone.
    ///
    /// The disk reads and the two effects are passed in, so the order and the count are testable
    /// without a bridge or the developer's own recent-projects file. A refusal is not counted — the
    /// directory stays in the list for the next startup to try again.
    static func reconcile(
        _ entries: [RecentProject],
        exists: (String) -> (directory: Bool, graph: Bool),
        drop: (RecentProject) -> Void,
        rebuild: (RecentProject) async -> Bool
    ) async -> ReconcileOutcome {
        let plan = plan(entries, exists: exists)
        for entry in plan.orphanRecords {
            drop(entry)
        }
        var imported = 0
        for entry in plan.imports {
            if await rebuild(entry) { imported += 1 }
        }
        return ReconcileOutcome(droppedRecords: plan.orphanRecords.count, imported: imported)
    }

    /// The welcome screen's one-line notice, or nil when nothing was imported.
    ///
    /// Spelled here rather than in the view so the wording is testable without a window, and the
    /// check stays silent about everything it did not rebuild.
    static func notice(imported count: Int) -> String? {
        guard count > 0 else { return nil }
        return count == 1 ? "Imported 1 project" : "Imported \(count) projects"
    }
}
