import Foundation

/// **What state a component is in**, as `project/componentStatus` answers it — the two facts a
/// navigator row shows.
///
/// The read is one for the whole list because the alternative is one call per row: the same question
/// asked N times, answered at N instants. The rule each answer follows is the core's, not this
/// file's — `stub` is a spec that says more than the component's own `CMakeLists.txt` whose fill has
/// not passed the gate (exactly what an `idf_add_component` leaves behind), `filled` is that spec
/// with a kept fill, `implied` is one nobody has described yet, and `noKind` is a component whose
/// manifest states no kind at all.
///
/// Beside them rides `framework`: the tool names the components it **ships** (its own list, the one
/// that refuses to edit them), so a row reads that answer rather than keeping a second list that could
/// drift. Shipped or kind-less, a component is one the tree **holds** — `isHeldByTheTree` — which is
/// the split both the Foundation viewer and the Project navigator group their lists by.
struct ComponentStatus: Decodable, Equatable, Identifiable {
    /// How much of the contract exists, as the core decided it.
    enum Fill: String, Decodable {
        /// A described component whose code is still the skeleton: the add writes exactly such a spec,
        /// so this is what a component reads as between being added and being filled.
        case stub
        case filled
        case implied
        /// `no_kind` on the wire: a component whose manifest states no kind, so there is nothing to
        /// imply and no door can read it back.
        case noKind = "no_kind"

        init(from decoder: Decoder) throws {
            let raw = (try? decoder.singleValueContainer().decode(String.self)) ?? ""
            // Lenient for the same reason `ComponentSpec` is: a state a newer core invents reads as
            // "nothing has been said yet", which is the conservative reading rather than a green dot.
            self = Fill(rawValue: raw) ?? .implied
        }
    }

    /// The newest recorded run of `idf_component_edit` for this component — the gate's verdict, not
    /// the code's. `nil` means there is no run at all, which is not the same as a run that failed.
    struct Gate: Decodable, Equatable {
        var success: Bool
        /// The files already said what was asked: nothing moved, and the request is in effect.
        var upToDate: Bool
        /// How far verification reached, already worded by the core (`HostOnly`, `WithTarget`).
        var verified: String
        /// What the optional second gate did, in the caller's terms.
        var chipBuild: String
        /// When the run happened (RFC 3339), shown as the core stamped it.
        var at: String

        enum CodingKeys: String, CodingKey {
            case success, verified, at
            case upToDate = "up_to_date"
            case chipBuild = "chip_build"
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            success = (try? c.decode(Bool.self, forKey: .success)) ?? false
            upToDate = (try? c.decode(Bool.self, forKey: .upToDate)) ?? false
            verified = (try? c.decode(String.self, forKey: .verified)) ?? ""
            chipBuild = (try? c.decode(String.self, forKey: .chipBuild)) ?? ""
            at = (try? c.decode(String.self, forKey: .at)) ?? ""
        }

        /// `HostOnly` and `WithTarget` are the two words the core writes; anything else is passed
        /// through as it stands rather than guessed at.
        var verificationWord: String {
            switch verified {
            case "HostOnly": return "host test only"
            case "WithTarget": return "host test and the chip build"
            default: return verified.isEmpty ? "checked" : verified
            }
        }
    }

    /// The component's directory name — the identity the analyzer gives its row.
    var name: String
    /// What its manifest says, or the kind its stored spec states for a silent manifest.
    var kind: String?
    /// The **framework** component this is — `"toolkit"`, `"ramen"` or `"actors"` — and `nil` for
    /// everything the library grows itself.
    ///
    /// Sent by the core from the tool's own list, the same answer `SubprojectInfo.componentFramework`
    /// carries: a navigator that drew its own copy of the split could only disagree with the tool that
    /// refuses to edit these.
    var framework: String?
    var fill: Fill
    var freshness: ComponentSpec.Freshness
    var gate: Gate?
    /// Whether the newest **kept** run left the record undecided: the code was written and its gate
    /// accepted it, but the decision that would mark the spec filled never landed. The row's two dots
    /// would otherwise disagree — a kept gate beside a half-shaded stub — with nothing to say why.
    ///
    /// The core computes it from the same two facts this row already holds (a stub spec and a kept
    /// gate), so the row reads that answer rather than deriving a second one that could drift.
    var recordUndecided: Bool
    /// **Why the record cannot be trusted**, in the check's own words: the part's own `device-facts`
    /// document, a kind the manifest agrees with, a device a driver has, the build requirements the
    /// catalogue states (`kconfig`, `seam`, `host_test_requires`).
    ///
    /// Nothing about the rendered `SPIRE.component.yaml` is said here: that file is the graph's
    /// projection, so a copy that has drifted is stale and regenerated rather than a finding about
    /// the record.
    ///
    /// The same sentences `idf_component_audit` reports and the shipped-spec test runs, asked of the
    /// spec the core already read: one answer, so a row's dot, a pane's section and a repair's reason
    /// cannot describe one record three ways. Empty for a component nobody has described — there is no
    /// record to follow, which is not a record that cannot be — and for a shipped one, whose record is
    /// the template's.
    var problems: [String]

    /// The row identity: a component's name is unique within its library, which is the scope this
    /// read is made in.
    var id: String { name }

    enum CodingKeys: String, CodingKey {
        case name, kind, framework, fill, freshness, gate, problems
        case recordUndecided = "record_undecided"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = (try? c.decode(String.self, forKey: .name)) ?? ""
        kind = try? c.decode(String.self, forKey: .kind)
        framework = try? c.decode(String.self, forKey: .framework)
        fill = (try? c.decode(Fill.self, forKey: .fill)) ?? .implied
        freshness = (try? c.decode(ComponentSpec.Freshness.self, forKey: .freshness)) ?? .absent
        gate = try? c.decode(Gate.self, forKey: .gate)
        // A core that predates the key sends none: the conservative reading is "not undecided", which
        // leaves the dots exactly as they were rather than inventing a disagreement.
        recordUndecided = (try? c.decode(Bool.self, forKey: .recordUndecided)) ?? false
        problems = (try? c.decode([String].self, forKey: .problems)) ?? []
    }
}

extension ComponentStatus {
    /// Whether the **tree holds** this component rather than the library owning it — shipped with the
    /// framework, or stating no kind of its own.
    ///
    /// The same split `ProjectInfo` draws between `ownComponents` and `heldComponents`, from the same
    /// two facts: `framework` decides shipment, and `fill == .noKind` is a manifest with no
    /// `SPIRE_COMPONENT_KIND` line for a spec to be implied from. Both are listed apart under the same
    /// heading in both views, so a component is grouped the same wherever it is listed.
    var isHeldByTheTree: Bool { framework != nil || fill == .noKind }

    /// **What a held component is**, in one paragraph — the descriptive text its pane shows instead of
    /// the two contract facts, which describe a door this library cannot open for it.
    ///
    /// A shipped component is the framework's promise: it arrives complete. One that states no kind is
    /// the tree's silence, and `specSummary` already words that answer — reused rather than repeated,
    /// so the pane and the tooltip cannot describe one file two ways. A shipped component that also
    /// states nothing reads as shipped: the framework is the stronger fact. `nil` for a component the
    /// library owns, whose facts are the contract and the last run.
    var heldSummary: String? {
        if let framework {
            return "\(name) ships with the \(framework) framework: it arrives complete, so there is "
                 + "nothing to write in it and nothing to remove from it."
        }
        if fill == .noKind { return specSummary }
        return nil
    }

    /// What the row's **contract dot** says, in one sentence: the held paragraph when the tree holds the
    /// component, because "its first edit is what decides one" is not true of a component nobody can
    /// edit (a shipped one) — and, for a kind-less one, the held paragraph is the same sentence anyway.
    var specRowSummary: String { heldSummary ?? specSummary }

    /// Whether the record can be **followed** — the one fact about a component that is not about its
    /// contract or its last run: a component can be filled, current and kept by its gate and still stand
    /// on another device's document.
    var hasProvenanceProblems: Bool { !problems.isEmpty }

    /// The provenance mark's glyph, or `nil` when there is nothing to mark. A row whose record follows
    /// says nothing here: a green tick beside a contract nobody has decided would be a claim the row has
    /// not earned.
    var provenanceSymbol: String? { hasProvenanceProblems ? "exclamationmark.triangle.fill" : nil }

    /// The sentence the mark carries: every finding, one per line, in the check's own words — the same
    /// sentences the pane lists and a repair answers with.
    var provenanceSummary: String { problems.joined(separator: "\n") }

    /// The whole row for a screen reader, in one string: the contract, the gate, and — only when there
    /// is one — the finding that the record cannot be followed.
    var rowAccessibilityLabel: String {
        hasProvenanceProblems
            ? "\(specRowSummary) \(gateSummary) \(provenanceSummary)"
            : "\(specRowSummary) \(gateSummary)"
    }

    /// The contract dot in one sentence — what exists, and whether the record still ratifies it.
    ///
    /// A `stale` spec is *filled* and not current: both are true, and saying only one of them would be
    /// a half-answer. `absent` for a filled spec is the odd one — a stored spec with no record — and it
    /// is said plainly rather than folded into "current". A `stub` is the same four states one noun
    /// short: the prose is decided, and the code is still the skeleton.
    var specSummary: String {
        switch fill {
        case .noKind:
            return "\(name) states no kind in its CMakeLists.txt, so there is no spec to read: nothing "
                 + "can be filled in until it says what it is."
        case .implied:
            return "\(name) is implied from its own CMakeLists.txt: no spec has been decided for it, "
                 + "and its first edit is what decides one."
        case .stub:
            // Described and not written — but *why* it is still a stub is what a reader needs, and it
            // is one of three states: no fill has run, the fill was refused and reverted, or the fill
            // was kept and the record of it was not written.
            if recordUndecided {
                return "\(name)'s fill was kept — the code moved — but the record of it was not "
                     + "written, so the spec still reads as a stub."
            }
            if gate?.success == false {
                return "\(name) is still a stub: its last fill was refused and reverted, so its code "
                     + "is still the skeleton."
            }
            // Described and not written: the same structure as `filled`, with the other half missing —
            // the prose is there, the code is the template, and neither state may imply the other.
            switch freshness {
            case .current:
                return "\(name) is a stub: a spec was decided for it, and its code is still the "
                     + "skeleton no fill has written."
            case .stale:
                return "\(name) is a stub, and the spec has changed since it was decided: it is "
                     + "described, and no fill has been kept."
            case .absent:
                return "\(name) has a stored spec and no record deciding it, and its code is still "
                     + "the skeleton."
            }
        case .filled:
            switch freshness {
            case .current:
                return "\(name) is filled: the graph records a decided spec, and the record still "
                     + "ratifies it."
            case .stale:
                return "\(name) is filled, but the decision is stale: the spec in the graph has "
                     + "changed since it was decided."
            case .absent:
                return "\(name) has a stored spec, but no record decided it."
            }
        }
    }

    /// The gate dot in one sentence: what the newest run decided, and what was checked.
    ///
    /// A refusal is not the code's state — the files were put back — so it is worded as the run's
    /// outcome, which is the thing a reader needs before asking for the same change again.
    var gateSummary: String {
        guard let gate else {
            return "\(name) has never been written: no edit run is recorded for it."
        }
        let checked: String
        if gate.chipBuild.isEmpty {
            checked = "verified with the \(gate.verificationWord)"
        } else {
            checked = "verified with the \(gate.verificationWord) · \(gate.chipBuild)"
        }
        let when = gate.at.isEmpty ? "" : " · \(gate.at)"
        if !gate.success {
            return "\(name)'s last run was refused and reverted — \(checked)\(when)."
        }
        if recordUndecided {
            return "\(name)'s last run was kept — \(checked)\(when) — but the record of it was not "
                 + "written, so the spec still reads as a stub."
        }
        if gate.upToDate {
            return "\(name)'s last run was already true: the files said what was asked — \(checked)\(when)."
        }
        return "\(name)'s last run was kept — \(checked)\(when)."
    }
}
