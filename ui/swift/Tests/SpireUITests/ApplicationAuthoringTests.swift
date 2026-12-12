import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that answers by method name and remembers what it was asked.
///
/// The pipeline's structure is a *sequence of calls*, so the interesting assertions are which calls arrived,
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

/// A design as the core hands one back — a spec for reading, and the JSON that is scaffolded.
private func designSpecFixture() -> [String: Any] {
    [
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
}

/// A reviewed design as the core hands one back: the decoded spec for reading, the JSON for scaffolding.
private func reviewedFixture() throws -> ApplicationAuthoring.Reviewed {
    let spec = designSpecFixture()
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

/// **A compose answer, as `createProject/ComposeApplication` gives one** — the spec, the composition it
/// rendered, the door the core named, and what became of the file the caller's `rootDir` named.
///
/// `written: false` is the kept-a-person's-file case, which is the one an answer has to be able to say
/// without being a failure.
private func composeReply(
    written: Bool,
    note: String? = nil,
    boardNote: String? = nil
) throws -> String {
    var answer: [String: Any] = [
        "spec": designSpecFixture(),
        "composition": "framework: actors\nunits: []\n",
        "marker": "// spire:actors",
        "source": "model",
        "file": [
            "path": "/tmp/meter/composition.spire",
            "written": written,
            "note": note ?? (written ? "written" : "kept"),
        ],
    ]
    if let boardNote { answer["note"] = boardNote }
    return String(
        data: try JSONSerialization.data(withJSONObject: answer),
        encoding: .utf8
    ) ?? "{}"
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

/// **A description becomes a design, and the design lands in the tree.** The compose door is the one
/// that turns prose into the file the scaffold and the fill consume, so what it must *send* is the
/// description, the catalogue's own board (chip and BSP with it) and the tree the design belongs in —
/// and what it must leave behind is a review holding the core's own JSON plus the note saying the file
/// was written.
///
/// The spec is asserted by its content, not by a decode: what is reviewed is what gets scaffolded, and
/// it is the core's JSON in both places.
@Test("A composed design is held for review and written into the tree it names")
@MainActor
func aComposedDesignIsHeldForReview() async throws {
    let backend = ScriptedBackend()
    backend.replies["createProject/ComposeApplication"] = try composeReply(written: true)
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let composed = await authoring.compose(
        bridge: bridge,
        description: "a PM2.5 meter on a small screen",
        board: ApplicationAuthoring.boardPayload(
            board: "m5stack-core-s3",
            chip: "esp32s3",
            bsp: "espressif/m5stack_core_s3"
        ),
        name: "meter",
        libraryRoot: "/tmp/library",
        rootDir: "/tmp/meter"
    )

    #expect(composed)
    #expect(authoring.reviewed?.source == "model",
            "the door the core named travels with the design: \(String(describing: authoring.reviewed?.source))")
    #expect(authoring.reviewed?.composition == "/tmp/meter/composition.spire",
            "the review names the file the design is in, which is the file to edit")
    #expect(authoring.reviewed?.spec["framework"] as? String == "actors",
            "the spec scaffolded is the core's own JSON, untouched")
    #expect(authoring.reviewed?.goal?.contains("the sensor is read") == true,
            "the composition's justification is the goal the fill is handed")
    #expect(authoring.compositionNote == "Written to /tmp/meter/composition.spire")
    #expect(authoring.creationLog.map(\.text).contains { $0.hasPrefix("Composed:") },
            "the log opens with what was composed: \(authoring.creationLog.map(\.text))")

    let params = backend.params(of: "createProject/ComposeApplication") ?? [:]
    #expect(params["description"] as? String == "a PM2.5 meter on a small screen")
    #expect(params["rootDir"] as? String == "/tmp/meter",
            "a design that lives only in an answer is a design no tree has")
    #expect(params["libraryRoot"] as? String == "/tmp/library",
            "the design's existing/stub claims are checked against the library it will compose")
    #expect(params["name"] as? String == "meter")
    let board = params["board"] as? [String: Any]
    #expect(board?["board"] as? String == "m5stack-core-s3")
    #expect(board?["chip"] as? String == "esp32s3")
    #expect(board?["bsp"] as? String == "espressif/m5stack_core_s3")
}

/// **A file a person has edited is kept, and the note names it.** Not a failure — it is the rule that a
/// file with a hand edit belongs to its author — but the design is then *not* the tree's, which is the
/// one thing the pane has to say before a scaffold reads the tree.
@Test("A composition file a person edited is named rather than replaced")
@MainActor
func aKeptCompositionFileIsNamed() async throws {
    let backend = ScriptedBackend()
    backend.replies["createProject/ComposeApplication"] = try composeReply(
        written: false,
        note: "/tmp/meter/composition.spire holds your edits, so it was left alone"
    )
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let composed = await authoring.compose(
        bridge: bridge,
        description: "a PM2.5 meter",
        board: ApplicationAuthoring.boardPayload(board: "m5stack-core-s3", chip: "esp32s3"),
        name: "meter",
        libraryRoot: nil,
        rootDir: "/tmp/meter"
    )

    #expect(composed, "the design is still reviewable — it is just not the file's")
    #expect(authoring.reviewed != nil)
    #expect(authoring.compositionNote?.contains("left alone") == true,
            "the core's own note, shown rather than paraphrased: \(String(describing: authoring.compositionNote))")
    #expect(authoring.creationLog.allSatisfy { $0.kind != .failed },
            "a kept file is the rule working, not a failure")
    #expect(!(backend.params(of: "createProject/ComposeApplication")?["libraryRoot"] is String),
            "no library named, so none is sent: an empty one would claim a library nobody has")
}

/// **A compose the core refuses leaves nothing to review and names why** — the same contract
/// `openComposition` keeps, so a caller's two doors behave the same way when they fail.
@Test("A refused compose leaves nothing to review and names the reason")
@MainActor
func aRefusedComposeLeavesNothingToReview() async {
    let backend = ScriptedBackend()
    backend.replies["createProject/ComposeApplication"] =
        #"{"error":"board `nope` is not in the catalogue, so nothing can be resolved against it"}"#
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let composed = await authoring.compose(
        bridge: bridge,
        description: "a PM2.5 meter",
        board: ApplicationAuthoring.boardPayload(board: "nope", chip: "esp32s3"),
        name: "meter",
        libraryRoot: nil,
        rootDir: "/tmp/meter"
    )

    #expect(!composed)
    #expect(authoring.reviewed == nil)
    #expect(authoring.failure?.contains("not in the catalogue") == true,
            "the core's own reason: \(String(describing: authoring.failure))")
    #expect(authoring.creationLog.last?.kind == .failed)
    #expect(authoring.compositionNote == nil, "nothing was written, so there is no file to report")
}

/// **The board payload is the catalogue entry**, not a paraphrase of it: the two derived names travel
/// only when they exist, because a `bsp` of `""` is a dependency key nobody validated, while the chip is
/// not optional at all — it decides the build target.
@Test("The board payload omits a BSP a board does not have")
func boardPayloadOmitsAnAbsentBsp() {
    let withBsp = ApplicationAuthoring.boardPayload(
        board: "m5stack-core-s3",
        chip: "esp32s3",
        bsp: "espressif/m5stack_core_s3"
    )
    #expect(withBsp["board"] as? String == "m5stack-core-s3")
    #expect(withBsp["chip"] as? String == "esp32s3")
    #expect(withBsp["bsp"] as? String == "espressif/m5stack_core_s3")

    let without = ApplicationAuthoring.boardPayload(board: "esp32-devkit", chip: "esp32", bsp: "")
    #expect(without["bsp"] == nil, "no BSP is Spire's own backend, not an empty dependency")
    #expect(without["chip"] as? String == "esp32", "the chip is not optional: it decides the target")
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

/// **A save answers the design it landed** — `createProject/SaveComposition` is `ParseComposition`'s
/// answer plus `file`, so the panel that saves an edit gets the review and the path to it from one call.
///
/// What the test pins is that structure: the text and the tree travel (a save with no `rootDir` would be a
/// reading that pretended to be a write), the design decodes from the spec the core sent, and the file
/// says where it landed. A door that answered a design with no file would leave the panel unable to say
/// what it had changed.
@Test("A saved composition is answered with the design and the file it landed in")
@MainActor
func aSaveAnswersTheDesignItLanded() async throws {
    let backend = ScriptedBackend()
    let answer: [String: Any] = [
        "spec": designSpecFixture(),
        "marker": "// spire:actors",
        "source": "composition_file",
        "file": [
            "path": "/tmp/meter/composition.spire",
            "written": true,
            "note": NSNull(),
        ],
    ]
    let json = try JSONSerialization.data(withJSONObject: answer)
    backend.replies["createProject/SaveComposition"] = String(data: json, encoding: .utf8) ?? "{}"
    let bridge = SpireBridge(backend: backend)

    let saved = await bridge.saveComposition(
        root: "/tmp/meter",
        text: "# edited in the design panel\nframework: actors\n"
    )

    #expect(saved.error == nil, "a save the core accepted is not a failure: \(String(describing: saved.error))")
    #expect(saved.design?.framework == "actors",
            "the design is the saved text's, so the review beside the editor follows what landed")
    #expect(saved.spec?["framework"] as? String == "actors")
    #expect(saved.file?.path == "/tmp/meter/composition.spire")
    #expect(saved.file?.written == true)
    #expect(saved.file?.note == nil, "a write that landed has nothing to explain")

    let params = backend.params(of: "createProject/SaveComposition") ?? [:]
    #expect(params["rootDir"] as? String == "/tmp/meter",
            "a composition is written into a tree's own root")
    #expect((params["text"] as? String)?.hasPrefix("# edited in the design panel") == true,
            "the text as typed is what travels — a comment is the file's own")
}

/// **A refused save lands nothing**, and the answer is the core's own words rather than a bare nil: a
/// refusal a panel could only render as "failed" is one a person cannot act on.
@Test("A refused save answers the core's reason and no file")
@MainActor
func aRefusedSaveAnswersTheReason() async {
    let backend = ScriptedBackend()
    backend.replies["createProject/SaveComposition"] = #"""
    {"error":"composition.spire states a design that does not hold together: actor `sensor` has no message kind\n\nNothing was written: a save lands only a design that holds together."}
    """#
    let bridge = SpireBridge(backend: backend)

    let saved = await bridge.saveComposition(root: "/tmp/meter", text: "framework: actors\n")

    #expect(saved.design == nil)
    #expect(saved.file == nil, "nothing was written, so there is no file to name")
    #expect(saved.error?.contains("Nothing was written") == true,
            "the refusal says the tree is unchanged: \(String(describing: saved.error))")
}


/// A `project/applicationDesign` answer for a tree that states a design — the file it is in, the spec
/// for reading, and the composition as the file holds it.
private func designOnTreeReply() throws -> String {
    let answer: [String: Any] = [
        "file": "composition.spire",
        "spec": designSpecFixture(),
        "yaml": "framework: actors\nunits: []\n",
    ]
    return String(data: try JSONSerialization.data(withJSONObject: answer), encoding: .utf8) ?? "{}"
}

/// A `createProject/ParseComposition` answer for that file — the raw spec the scaffold is handed.
private func parsedCompositionReply() throws -> String {
    let answer: [String: Any] = [
        "spec": designSpecFixture(),
        "marker": "// spire:actors",
        "source": "composition_file",
        "board": "test-board",
        "board_resolved": true,
        "wiring": [],
    ]
    return String(data: try JSONSerialization.data(withJSONObject: answer), encoding: .utf8) ?? "{}"
}

/// **A composition the conversation wrote is read back out of the tree, and the review is built from
/// what the tree states.**
///
/// The chat composes through the core's door, so Swift never sees `ComposeApplication`'s answer — the
/// file is the artifact. This pins the read-back: `project/applicationDesign` names the file and its
/// text, `ParseComposition` gives the raw spec the scaffold needs, and the review carries the door the
/// model decided rather than the file's name.
@Test("A composition the conversation wrote is read back as the review")
@MainActor
func aComposedDesignIsReadBackForReview() async throws {
    let backend = ScriptedBackend()
    backend.replies["project/applicationDesign"] = try designOnTreeReply()
    backend.replies["createProject/ParseComposition"] = try parsedCompositionReply()
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let read = await authoring.reviewComposedDesign(bridge: bridge, root: "/tmp/meter")

    #expect(read)
    #expect(authoring.failure == nil)
    #expect(authoring.reviewed?.source == ApplicationAuthoring.composedSource,
            "the model decided the composition; the file only carries it: \(String(describing: authoring.reviewed?.source))")
    #expect(authoring.reviewed?.composition == "/tmp/meter/composition.spire",
            "the tree names a file, and the review names where it is: \(String(describing: authoring.reviewed?.composition))")
    #expect(authoring.reviewed?.spec["framework"] as? String == "actors",
            "the spec scaffolded is the core's own JSON, untouched")
    #expect(authoring.reviewed?.goal?.contains("the sensor is read") == true,
            "the composition's justification is the goal the fill is handed")
    #expect(authoring.compositionNote == "Written to /tmp/meter/composition.spire")
    #expect(authoring.creationLog.map(\.text).contains { $0.hasPrefix("Composed:") },
            "the log opens with what was composed: \(authoring.creationLog.map(\.text))")
    #expect(backend.methods == ["project/applicationDesign", "createProject/ParseComposition"],
            "the file is read, then held to the same parser a file on a tree is: \(backend.methods)")
}

/// **A tree with no composition is an answer, not a failure** — the model may have asked a question
/// instead of composing, and that question is the turn's own answer. The read must leave the review
/// empty and say nothing.
@Test("A conversation that wrote no composition leaves nothing to review and no failure")
@MainActor
func anUnwrittenCompositionIsAnAnswer() async {
    let backend = ScriptedBackend()
    backend.replies["project/applicationDesign"] = #"{"file":null,"spec":null,"yaml":null}"#
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()

    let read = await authoring.reviewComposedDesign(bridge: bridge, root: "/tmp/undesigned")

    #expect(!read)
    #expect(authoring.reviewed == nil)
    #expect(authoring.failure == nil,
            "nothing stated is not a failure: \(String(describing: authoring.failure))")
    #expect(authoring.creationLog.isEmpty, "there was nothing to read, so nothing to log")
    #expect(backend.methods == ["project/applicationDesign"],
            "no file text, so the parser is not asked: \(backend.methods)")
}

/// **The review ends when a scaffold reaches its end.** The design is in the tree and the units are
/// written from it, so the card goes back to the designed surface rather than offering the same
/// scaffold again — while the account of the run stays in the log.
@Test("A finished scaffold ends the review and keeps its account")
@MainActor
func aFinishedScaffoldEndsTheReview() {
    let authoring = ApplicationAuthoring()

    authoring.appendLogLine("Built ✓", kind: .done)
    #expect(authoring.creationLog.count == 1)

    authoring.endReview()

    #expect(authoring.reviewed == nil, "there is no step left to offer")
    #expect(authoring.creationLog.map(\.text) == ["Built ✓"],
            "the log is the account of the run, not the review's")
}

/// A `createProject/Fill` answer with nothing to write — the run is walked to the check, and the plan's own
/// steps are not what it is about.
private let emptyFillPlanReply = """
{"goal":"read the sensor","language":"cpp","root_dir":"/tmp/spire-repaired","steps":[],
 "is_template":false}
"""

/// The gap the repair could not clear: a bus handle `board.hpp` never opens, so no rewrite of the file has
/// an answer for it.
private let unopenedSeamGap = "main/main.cpp:47 still declares `i2c_bus` as a value-initialised bus "
    + "handle — the scaffold's placeholder, not a handle any bus returned."

/// A `createProject/VerifyApplication` answer where the **refill** cleared one of the two gaps and left the
/// other: the structure of a check that tried, half-succeeded, and still has something to say.
///
/// Built as a dictionary rather than typed as JSON, because the gap sentence is long and a line continuation
/// inside a multi-line literal would put a newline inside a JSON string.
private func halfRepairedVerifyReply() throws -> String {
    let answer: [String: Any] = [
        "ok": false,
        "gaps": [unopenedSeamGap],
        "freshness": ["state": "fresh"],
        "refill": [
            "rounds": 1,
            "gapsBefore": 2,
            "gapsAfter": 1,
            "rewritten": ["main/main.cpp"],
            "reverted": [String](),
            "refused": [[String: Any]](),
            "unrepaired": [String](),
        ],
    ]
    return String(
        data: try JSONSerialization.data(withJSONObject: answer),
        encoding: .utf8
    ) ?? "{}"
}

/// **The check asks for the repair, and the sheet says what it did.**
///
/// The sheet is the caller that found the gap and cannot act on it: it has no editor to hand a person, and
/// it already holds the scaffold the core needs as the permission. So it asks the check to repair — the
/// request carries `refill: true` — and then names the file the core rewrote, instead of reporting a clean
/// verdict over a tree that a model changed underneath it.
///
/// The run stops on the gap that remained, and the message is the one a person reads: it says the repair
/// was tried, and what it left, rather than telling them to fix something nothing had attempted.
@Test("The check repairs a named file, and the sheet says so")
@MainActor
func theCheckRepairsANamedFileAndTheSheetSaysSo() async throws {
    let backend = ScriptedBackend()
    backend.replies["createProject/Scaffold"] = emptyScaffoldReply
    backend.replies["createProject/Fill"] = emptyFillPlanReply
    backend.replies["createProject/ExecutePlan"] = "[]"
    backend.replies["createProject/VerifyApplication"] = try halfRepairedVerifyReply()
    let bridge = SpireBridge(backend: backend)
    let authoring = ApplicationAuthoring()
    let reviewed = try reviewedFixture()

    let outcome = await authoring.run(
        bridge: bridge,
        root: "/tmp/spire-repaired",
        projectName: "repaired",
        structure: "idf_application",
        libraryRoot: "/tmp/library",
        design: reviewed
    )

    // The repair is **asked for**: a check that had to be talked into writing would be one this sheet
    // could not use, because there is no second call to make.
    let verify = backend.params(of: "createProject/VerifyApplication") ?? [:]
    #expect(verify["refill"] as? Bool == true,
            "the sheet asks the check to repair: \(String(describing: verify["refill"]))")
    #expect(verify["projectName"] as? String == "repaired",
            "and carries the name the decision is filed under")
    // And asks for a **second** round, because a run cannot ask again: the default of one would stop a
    // tree one edit short, and the gap a round leaves is the one only the next check can see.
    #expect(verify["maxRounds"] as? Int == 2,
            "and gives the repair a second round: \(String(describing: verify["maxRounds"]))")

    // What it did is in the log, by path — the only record of what a model wrote into the tree.
    let lines = authoring.creationLog.map(\.text)
    #expect(lines.contains { $0.hasPrefix("Repaired main/main.cpp:") },
            "the file the core rewrote is named: \(lines)")

    // And the stop is about the gap that is left, with the repair it survived.
    #expect(outcome == .stopped)
    let failure = try #require(authoring.failure)
    #expect(failure.contains("main/main.cpp:47"), "the remaining gap, verbatim: \(failure)")
    #expect(failure.contains("Spire asked the model to rewrite the file each gap names"),
            "the message says a repair was tried: \(failure)")
    #expect(failure.contains("1 file repaired: 2 gaps → 1"),
            "and what it left: \(failure)")
}

/// **A check that repaired nothing says nothing about a repair.**
///
/// The wording is pure and the two cases are different facts: with no refill in the answer there was no
/// round — the tree had no gaps, the caller asked for none, or nothing was stored to say what a model may
/// write — so the message must not claim Spire tried. The same function, one argument apart.
@Test("A composition gap with no refill carries no claim that one ran")
@MainActor
func aGapWithNoRefillCarriesNoClaim() {
    let gaps = ["main/main.cpp:12 still declares `bus` as a value-initialised bus handle"]
    let plain = ApplicationAuthoring.unfinishedComposition(gaps: gaps, refill: nil)
    #expect(plain.contains(gaps[0]))
    #expect(!plain.contains("Spire asked the model"),
            "nothing was attempted, so nothing is claimed: \(plain)")

    let tried = CompositionRefill(
        rounds: 1,
        gapsBefore: 1,
        gapsAfter: 1,
        rewritten: [],
        reverted: ["main/main.cpp"],
        refused: [],
        unrepaired: []
    )
    let attempted = ApplicationAuthoring.unfinishedComposition(gaps: gaps, refill: tried)
    #expect(attempted.contains("Spire asked the model to rewrite the file each gap names"))
    #expect(attempted.contains("no file changed: 1 gap → 1, 1 put back"),
            "the report is the honest one — a rewrite was written and put back: \(attempted)")
}

