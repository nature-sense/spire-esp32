import Foundation

/// A named LLM profile: one model connection, stored under a name.
///
/// The core keeps several of these side by side in `llm-profiles.json`. There is
/// no single "active" one any more — each *role* (base / planning / coding) is
/// assigned a profile by name, so a user keeps a cloud provider and a local
/// server configured once and points one role at each.
struct LLMProfile: Identifiable, Hashable {
    /// The name the profile is stored and assigned under.
    var name: String
    var config: LLMConfig

    var id: String { name }
}

/// The three roles a profile can be assigned to.
///
/// A role is a *pointer* at a profile, not a set of model names: what it decides
/// is which model + endpoint + key + settings a request uses, and what the core
/// adds beyond that is what the role means.
enum LLMRole: String, CaseIterable, Identifiable {
    /// The agent loop, tool calls, chat and streaming.
    case base
    /// Structured planning (project plans, task decomposition) — and the
    /// free-form design turns, which follow it.
    case planning
    /// Source generation and fixes.
    case coding

    var id: String { rawValue }

    /// The role as the sheet labels it.
    var title: String {
        switch self {
        case .base: return "Base (agent loop, chat, tools)"
        case .planning: return "Planning (plans, decomposition, design)"
        case .coding: return "Coding (source generation, fixes)"
        }
    }

    /// The role as the top-level settings screen labels it.
    ///
    /// There the choice is a *model*, and the role is which of the three jobs that
    /// model does — so the row reads "Planning Model", not "Planning (plans,
    /// decomposition, design)".
    var modelTitle: String {
        switch self {
        case .base: return "Base Model"
        case .planning: return "Planning Model"
        case .coding: return "Coding Model"
        }
    }

    /// One line on what a profile assigned here is actually asked to do.
    var detail: String {
        switch self {
        case .base:
            return "Every conversational turn, tool call and stream. Start here."
        case .planning:
            return "Long, low-temperature generation that must return valid JSON."
        case .coding:
            return "Whole-file rewrites and targeted edits, where a big output budget matters."
        }
    }
}

/// Which named profile each role uses — the store's `assignment`.
///
/// Empty only for a store that has never been written; the settings sheet shows
/// that as "nothing assigned yet".
struct LLMAssignment: Hashable {
    var base: String = ""
    var planning: String = ""
    var coding: String = ""

    /// The profile a role points at.
    func name(for role: LLMRole) -> String {
        switch role {
        case .base: return base
        case .planning: return planning
        case .coding: return coding
        }
    }

    /// Point a role at a profile.
    mutating func setName(_ name: String, for role: LLMRole) {
        switch role {
        case .base: base = name
        case .planning: planning = name
        case .coding: coding = name
        }
    }

    /// Read the core's `{ "base": …, "planning": …, "coding": … }` object.
    init() {}

    init(core: [String: Any]) {
        self.init()
        if let value = core["base"] as? String { base = value }
        if let value = core["planning"] as? String { planning = value }
        if let value = core["coding"] as? String { coding = value }
    }

    /// The roles that use a named profile, in display order.
    func roles(using name: String) -> [LLMRole] {
        guard !name.isEmpty else { return [] }
        return LLMRole.allCases.filter { self.name(for: $0) == name }
    }
}
