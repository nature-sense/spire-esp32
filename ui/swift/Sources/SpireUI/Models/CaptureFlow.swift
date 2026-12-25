import Foundation

/// Where a board or chip **capture** has got to — the `capture` payload the coordinator stamps on
/// an activity record, decoded.
///
/// The coordinator derives this from tool results (`crates/spire-esp32/src/actors/capture_flow.rs`)
/// and sends the **whole** flow on every record, so the reader never merges state: the newest
/// record with a `capture` object is the complete answer to "where are we?, and if it stopped,
/// where?". Every stage state comes from a tool result — a validation's `ok`, a write's `written`,
/// a reload's `profile` — so the stepper cannot claim more than the flow did.
///
/// Decoded leniently: a field the sender did not emit is `nil` or empty, because a stepper that
/// failed to decode would show nothing at all on the one turn a person is waiting for.
struct CaptureFlowSnapshot: Decodable, Hashable, Sendable {
    /// `board` or `chip` — which flow this is.
    let flow: String
    /// One entry per stage the flow runs, in order.
    let stages: [CaptureFlowStage]
    /// The flow's artifact landed.
    let complete: Bool
    /// The verdict, when there is one: `captured` or `failed`.
    let outcome: CaptureFlowOutcome?
    /// The flow is at rest because the model asked a question instead of calling a tool — "which
    /// board?" — so the next turn continues from the stages already settled.
    ///
    /// Optional so a payload that never carried the flag still decodes; read it as `isWaiting`.
    let waiting: Bool?

    /// True while the flow sits at rest on a question the person has not answered.
    var isWaiting: Bool { waiting ?? false }

    /// The banner a finished — or refused — flow shows.
    ///
    /// `nil` while the flow runs, which is the honest answer: "still going" is what the active row
    /// and the composer's "Working…" already say.
    var verdict: CaptureFlowVerdict? {
        switch outcome?.kind {
        case "captured":
            let id = outcome?.id.flatMap { $0.isEmpty ? nil : $0 }
            return .captured(id)
        case "failed":
            return .failed(outcome?.stage.map(CaptureFlowStage.label(for:)) ?? "capture")
        default:
            return nil
        }
    }

    /// The one line the compact pane shows instead of six rows — the refusal's own words when
    /// there is one, because "failed" without the reason is the half a reader already knew.
    var summary: String {
        switch verdict {
        case .captured(let id):
            return id.map { "✓ Captured `\($0)`" } ?? "✓ Captured"
        case .failed(let stage):
            let detail = stages.first(where: { $0.isFailed && $0.label == stage })?.detail
            if let detail, !detail.isEmpty { return "✗ \(stage): \(detail)" }
            return "✗ Failed at \(stage.lowercased())"
        case nil:
            // The stage being worked on, else the last one that finished — unless the flow is at
            // rest on a question, which names no stage and says so instead.
            if isWaiting { return "… Waiting for your answer" }
            let active = stages.last(where: { $0.isActive })
            let done = stages.last(where: { $0.isDone })
            guard let stage = active ?? done else { return "…" }
            return "\(active == nil ? "✓" : "…") \(stage.label)"
        }
    }
}

/// How a capture ended, once it has.
enum CaptureFlowVerdict: Hashable, Sendable {
    case captured(String?)
    case failed(String)
}

/// One stage of the capture, as the coordinator left it.
struct CaptureFlowStage: Decodable, Hashable, Sendable, Identifiable {
    /// `research`, `chip_validate`, `chip_write`, `board_validate`, `board_write`, `profile`.
    let stage: String
    /// `pending`, `active`, `done`, `failed`, `skipped`.
    let state: String
    /// The one sentence a reader sees: the refusal for a failed stage, or what is left to confirm
    /// for a passing one that carried unconfirmed facts.
    let detail: String?
    /// The tool's own words — verbatim from the result that produced the stage.
    let evidence: CaptureFlowEvidence?

    var id: String { stage }

    var isPending: Bool { state == "pending" }
    var isActive: Bool { state == "active" }
    var isDone: Bool { state == "done" }
    var isFailed: Bool { state == "failed" }
    var isSkipped: Bool { state == "skipped" }

    /// The stage's name in a sentence — the same words the coordinator's activity line uses.
    var label: String { Self.label(for: stage) }

    /// A stage's name from its key, so a failing flow's verdict can name the stage it stopped at.
    static func label(for stage: String) -> String {
        switch stage {
        case "research": return "Research"
        case "chip_validate": return "Chip validation"
        case "chip_write": return "Chip write"
        case "board_validate": return "Board validation"
        case "board_write": return "Board write"
        case "profile": return "Profile read-back"
        default: return stage
        }
    }

    /// Facts the tool reported as stated-but-unconfirmed. **A warning, never a failure**: the
    /// catalogue accepts them, and the capture is honest for naming them.
    var warnings: [String] { evidence?.unconfirmed ?? [] }

    /// How many diagnostics the tool carried beyond the one `detail` already shows, so a truncated
    /// row can say there are more rather than silently dropping them.
    var hiddenDiagnostics: Int {
        guard let evidence else { return 0 }
        return max(0, evidence.diagnosticCount - 1)
    }
}

/// What a tool result said about a stage, verbatim from `platform/validate` and `platform/write`.
struct CaptureFlowEvidence: Decodable, Hashable, Sendable {
    let refusals: [String]
    let missing: [String]
    /// Facts whose origin is stated and still to be confirmed — amber, never red.
    let unconfirmed: [String]
    let schemaError: String?
    let parseError: String?
    /// A write or a reload refused for a reason outside the document (`already exists`, a profile
    /// that does not resolve).
    let error: String?

    private enum CodingKeys: String, CodingKey {
        case refusals, missing, unconfirmed, error
        case schemaError = "schema_error"
        case parseError = "parse_error"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        refusals = try c.decodeIfPresent([String].self, forKey: .refusals) ?? []
        missing = try c.decodeIfPresent([String].self, forKey: .missing) ?? []
        unconfirmed = try c.decodeIfPresent([String].self, forKey: .unconfirmed) ?? []
        schemaError = try c.decodeIfPresent(String.self, forKey: .schemaError)
        parseError = try c.decodeIfPresent(String.self, forKey: .parseError)
        error = try c.decodeIfPresent(String.self, forKey: .error)
    }

    /// Everything the tool said, counted as one list so `detail` plus `hiddenDiagnostics` account
    /// for all of it.
    var diagnosticCount: Int {
        refusals.count + missing.count + unconfirmed.count
            + (schemaError == nil ? 0 : 1) + (parseError == nil ? 0 : 1)
            + (error == nil ? 0 : 1)
    }
}

/// How the flow ended: the entry it captured, or the stage it stopped at.
struct CaptureFlowOutcome: Decodable, Hashable, Sendable {
    /// `captured` or `failed`.
    let kind: String
    /// The entry id the write reported, on `captured`.
    let id: String?
    /// The stage that refused, on `failed`.
    let stage: String?
}
