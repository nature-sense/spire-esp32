import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that answers by method name and remembers what it was asked.
///
/// The pipeline's shape is a *sequence of calls*, so the interesting assertions are which calls arrived,
/// in what order, and with what in their params — not what a tree on disk looks like. Scripting replies
/// per method is what lets a run be walked to its first stop without a core, an LLM or a toolchain.
private final class ScriptedBackend: UIBackend, @unchecked Sendable {
    /// Per-method replies, keyed by the `method` string the bridge sent.
    var replies: [String: String] = [:]
    /// What everything else answers.
    var defaultReply = #"{"success":true}"#
    private(set) var calls: [(method: String, params: [String: Any])] = []

    func send(_ data: Data) async throws -> Data {
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        let method = object?["method"] as? String
        let params = object?["params"] as? [String: Any] ?? [:]
        if let method { calls.append((method, params)) }
        if let method, let reply = replies[method] { return Data(reply.utf8) }
        return Data(defaultReply.utf8)
    }

    var methods: [String] { calls.map(\.method) }

    func params(of method: String) -> [String: Any]? {
        calls.first { $0.method == method }?.params
    }

    func waitForEvent(timeoutMs: UInt32) -> String? { nil }
    func drainBuildEvents() -> String? { nil }
    func waitForBuildEvent(timeoutMs: UInt32) -> String? { nil }
}

/// The smallest `ScaffoldSpec` the decoder accepts — the run's subject is the calls it makes, not the
/// tree it is told was written.
private let emptyScaffoldReply = """
{"structural_files":[],"fill_roots":[],"dependency_sections":[],"platform_targets":[],
 "build_system":"cmake","structure":"idf_application","embedded":true}
"""

/// A reviewed design as the core hands one back: the decoded spec for reading, the JSON for scaffolding.
private func reviewedFixture() throws -> ApplicationAuthoring.Reviewed {
    let spec: [String: Any] = [
        "framework": "actors",
        "justification": "Because the sensor is read while the screen and the radio go on.",
        "board": ["chip": "esp32s3", "bsp": "espressif/m5stack_core_s3", "hal": "bsp"],
        "units": [
            [
                "id": "device-0", "kind": "component", "role": "driver",
                "source": "write", "provides": "reading-0",
            ],
            ["id": "actor-0", "kind": "actor", "message": "reading-set"],
        ],
        "wiring": ["device-0 -> actor-0"],
        "messages": [["id": "reading-set", "kinds": ["Reading"]]],
        "resources": [["name": "device0", "via": "i2c", "bus": "i2c0", "address": "0x69"]],
    ]
    let design = try JSONDecoder().decode(
        ApplicationDesign.self,
        from: JSONSerialization.data(withJSONObject: spec)
    )
    return ApplicationAuthoring.Reviewed(
        design: design,
        spec: spec,
        source: "composition_file",
        composition: "composition.spire",
        goal: design.justification
    )
}

/// **A creation with no design writes the skeleton and stops there.**
///
/// This is the whole of what creating an ESP32 application now costs: a scaffold, and nothing else.
/// The model legs are gated on a design, and a design-less run must not invent one — the tree is a
/// skeleton on purpose, and the pane that offers the design is the thing that fills it in. Only the
/// scaffold is scripted, so a leg that ran would show up as a call nobody answered in the script.
@Test("A creation with no design writes the skeleton and runs no model leg")
@MainActor
func aCreationWithNoDesignWritesTheSkeleton() async {
    let backend = ScriptedBackend()
    backend.replies["createProject/Scaffold"] = emptyScaffoldReply
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let outcome = await authoring.run(
        bridge: bridge,
        root: "/tmp/spire-skeleton",
        projectName: "skeleton",
        structure: "idf_application",
        libraryRoot: "/tmp/library",
        design: nil
    )

    #expect(outcome == .created)
    #expect(authoring.failure == nil)
    #expect(!authoring.isCreating)
    #expect(backend.methods == ["createProject/Scaffold"],
            "no design means no apply, no fill, no verify and no build: \(backend.methods)")

    let params = backend.params(of: "createProject/Scaffold") ?? [:]
    #expect(params["application"] == nil, "a skeleton states no design")
    #expect(params["structure"] as? String == "idf_application")
    #expect(params["embeddedRoot"] as? String == "/tmp/library")
    #expect(params["designSource"] == nil, "there is no design to have come through a door")
    #expect((params["platforms"] as? [String])?.isEmpty ?? false,
            "no composition, so no chip: \(String(describing: params["platforms"]))")

    // The account of the run says what it did, and it is the account of one phase.
    #expect(authoring.creationLog.map(\.text).contains("Scaffolded"))
    #expect(authoring.creationLog.allSatisfy { $0.kind != .failed })
}


/// **A reviewed design reaches the library before the tree is written**, and then the fill is asked to
/// write the composition that design states.
///
/// The order is the point: a stub the design asked for has to exist — with its manifest, so the
/// application's `REQUIRES` resolves — before `createProject/Scaffold` writes a `REQUIRES` that names
/// it. What stops the run here is the fill answering nothing, which is the last thing a script with no
/// model can do; the assertions are about how far it got and in what order.
@Test("A reviewed design is applied to the library, scaffolded, then filled")
@MainActor
func aReviewedDesignIsAppliedThenScaffoldedThenFilled() async throws {
    let backend = ScriptedBackend()
    backend.replies["createProject/Scaffold"] = emptyScaffoldReply
    backend.replies["createProject/Fill"] = #"{"error":"LLM unavailable"}"#
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()
    let reviewed = try reviewedFixture()

    let outcome = await authoring.run(
        bridge: bridge,
        root: "/tmp/spire-designed",
        projectName: "designed",
        structure: "idf_application",
        libraryRoot: "/tmp/library",
        design: reviewed
    )

    #expect(outcome == .stopped, "the fill answered a reason, so the run stops on it")
    #expect(backend.methods == ["tools/call", "createProject/Scaffold", "createProject/Fill"],
            "apply first, scaffold second, fill third: \(backend.methods)")
    let apply = backend.params(of: "tools/call") ?? [:]
    #expect(apply["tool"] as? String == "idf_apply_design",
            "the design is applied through the library's own tool")
    #expect((apply["args"] as? [String: Any])?["root"] as? String == "/tmp/library",
            "the design's stubs are written into the library the caller named")

    let scaffold = backend.params(of: "createProject/Scaffold") ?? [:]
    #expect(scaffold["application"] != nil, "the approved spec is what gets scaffolded")
    #expect(scaffold["designSource"] as? String == "composition_file")
    #expect(scaffold["platforms"] as? [String] == ["esp32s3"],
            "the composition's own chip is the only platform there is")

    // And the reason the fill gave is what the caller is left holding.
    #expect(authoring.failure?.contains("LLM unavailable") == true,
            "the core's own reason, not a bare nil: \(String(describing: authoring.failure))")
}

/// **A composition the core refuses writes nothing and says why.** The run that was never reviewed is
/// the run with no design — so a refusal has to leave the review empty rather than half-filled.
@Test("A refused composition leaves nothing to review and names the reason")
@MainActor
func aRefusedCompositionLeavesNothingToReview() async {
    let backend = ScriptedBackend()
    backend.replies["createProject/ParseComposition"] = #"{"error":"no framework"}"#
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let opened = await authoring.openComposition(
        bridge: bridge,
        text: "framework: nope",
        name: "bad.spire"
    )

    #expect(!opened)
    #expect(authoring.reviewed == nil)
    #expect(authoring.failure == "no framework")
    #expect(authoring.creationLog.last?.kind == .failed)
}

/// **No composition is an answer, not a failure** — which is what lets a pane tell an application that
/// has not been designed from one whose design could not be read.
@Test("An application with no composition is answered as undesigned, not as a failure")
@MainActor
func anUndesignedApplicationIsAnAnswer() async {
    let backend = ScriptedBackend()
    backend.replies["project/applicationDesign"] = "{}"
    let bridge = SpireBridge(backend: backend)

    let found = await bridge.fetchApplicationDesign(root: "/tmp/undesigned")

    #expect(found.design == nil)
    #expect(found.error == nil,
            "a project nobody has designed states nothing: \(String(describing: found.error))")
}

