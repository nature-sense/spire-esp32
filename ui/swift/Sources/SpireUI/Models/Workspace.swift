import Foundation

/// The two worlds the window shows: what the boards and chips **are**, and what you are building
/// with them.
///
/// This is a top-level axis, not a mode inside the project workspace. Foundation is browsable with
/// no project open at all — the boards, the tools, the component library and the knowledge corpus
/// are the application's own furniture, not a project's — and the choice survives opening or
/// closing a project. The shell around it (workspace bar, icon rail, status bar) is constant; only
/// the content area changes.
enum Workspace: String, CaseIterable, Identifiable, Hashable {
    case foundation = "Foundation"
    case project = "Project"

    var id: String { rawValue }

    /// The glyph beside the segment, where there is room for one.
    var icon: String {
        switch self {
        case .foundation: return "square.stack.3d.up"
        case .project: return "hammer"
        }
    }
}
