import Foundation

/// The four things Foundation is made of.
///
/// These used to be four floating windows behind four icon-rail buttons. They are sections of one
/// workspace now, and they are **named**: "Boards & Chips" and "Component Library" are different
/// questions, and a 48px rail has no room to say which glyph asks which. A labeled list can.
enum FoundationSection: String, CaseIterable, Identifiable, Hashable {
    case boards = "Boards & Chips"
    case tools = "Tools"
    case library = "Component Library"
    case knowledge = "Knowledge"

    var id: String { rawValue }

    var icon: String {
        switch self {
        case .boards: return "cpu"
        case .tools: return "wrench.and.screwdriver"
        case .library: return "shippingbox"
        case .knowledge: return "books.vertical"
        }
    }

    /// What the section answers, in one line — shown as the row's tooltip rather than printed
    /// under every name, because the names are already the point.
    var summary: String {
        switch self {
        case .boards:
            return "Every board and chip the graph holds, and every fact declared about it."
        case .tools:
            return "Core tools, build-system tools and MCP servers this app can call."
        case .library:
            return "The vendored component library's components, and the state of their contracts."
        case .knowledge:
            return "The corpora the assistant retrieves from, and what has been ingested."
        }
    }
}
