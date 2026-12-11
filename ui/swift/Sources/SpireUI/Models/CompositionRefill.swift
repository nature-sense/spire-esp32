import Foundation

/// What a composition **refill** did: the rounds `createProject/BuildComposition` and
/// `createProject/VerifyApplication` may spend repairing a tree that disagrees with its own design.
///
/// The core keeps the scaffold a tree was written from, so a gap that names a file is one edit away from
/// cleared — and the sheet is exactly the caller that holds such a gap and cannot act on it. A refill is
/// that edit, made by the model, judged by the same check that found the gap: a round is kept only when it
/// leaves **strictly fewer** gaps, and one that does not is put back byte for byte.
///
/// Absent from an answer when no round ran (the tree had no gaps, the caller asked for none, or there was
/// no scaffold to say what a model may rewrite) — a report of rounds that never happened would be a lie
/// about what the call did, so the field is simply not there.
struct CompositionRefill: Codable, Equatable {
    /// Rounds that reached a model. Never zero in a decoded report.
    let rounds: Int
    /// The gaps the first round was handed — the "from" of the only number that says whether it helped.
    let gapsBefore: Int
    /// The gaps the tree carries once the rounds are done.
    let gapsAfter: Int
    /// Files this repair wrote and **left in place**. A file whose round was put back is in `reverted`.
    let rewritten: [String]
    /// Files put back because their round did not make the tree strictly nearer its design.
    let reverted: [String]
    /// Rewrites that were refused, each with the core's reason — a proposal that did not parse, a file that
    /// could not be written, an answer that changed nothing.
    let refused: [Refusal]
    /// The gaps no file of the model's answers: a locked file's, or one that names no file at all.
    let unrepaired: [String]

    struct Refusal: Codable, Equatable {
        let path: String
        let reason: String
    }

    /// One line for the sheet: what happened, in the terms somebody waiting reads.
    ///
    /// The round count is said only when it is more than one, because "2 rounds" is the interesting fact —
    /// it is the sign that the first answer was incomplete — while "1 round" is what a repair normally
    /// costs and saying it every time is noise.
    var summary: String {
        let repaired = rewritten.count
        var text = repaired == 0
            ? "no file changed"
            : "\(repaired) file\(repaired == 1 ? "" : "s") repaired"
        if rounds > 1 {
            text += " in \(rounds) rounds"
        }
        text += ": \(gapsBefore) gap\(gapsBefore == 1 ? "" : "s") → \(gapsAfter)"
        if !reverted.isEmpty {
            text += ", \(reverted.count) put back"
        }
        if !refused.isEmpty {
            text += ", \(refused.count) refused"
        }
        return text
    }

    /// Whether the rounds left the tree nearer its design. Read as the *difference* rather than as
    /// `gapsAfter == 0`: a repair that halved the gaps did something worth saying, even if it did not
    /// finish the job.
    var helped: Bool { gapsAfter < gapsBefore }
}
