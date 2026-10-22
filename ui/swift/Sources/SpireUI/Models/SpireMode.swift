import Foundation

/// The main modes of the Spire app.
///
/// These are modes of the **Project** workspace only. Foundation is a separate world (`Workspace`),
/// with its own labeled sections — "Tools" lived here once, and a mode switch cannot say what a
/// labeled section can.
enum SpireMode: String, CaseIterable, Identifiable, Hashable, Sendable {
    case explorer  = "Explorer"
    case project   = "Project"
    case planning  = "Planning"

    var id: String { rawValue }

    var icon: String {
        switch self {
        case .explorer: return "folder"
        case .project:  return "hammer"
        case .planning: return "brain"
        }
    }
}
