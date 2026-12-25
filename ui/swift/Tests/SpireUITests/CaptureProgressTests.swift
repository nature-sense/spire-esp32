import Testing
import Foundation
@testable import SpireUI

/// **Which activity line the chat shows while an authoring flow runs.**
///
/// An authoring flow emits one `board/capture`, `chip/capture` or `component/create` line per tool
/// round onto the same stream a build writes to. The rule that matters is that only an authoring
/// flow's own rounds reach the one-line status under "Working…": a compiler's line belongs to the
/// build log, and showing it in the sheet would make the progress lie about what the flow is doing.
@MainActor
struct CaptureProgressTests {
    private func line(
        _ text: String,
        level: String = "info",
        source: String?,
        capture: CaptureFlowSnapshot? = nil
    ) -> SpireBridge.BuildEventLine {
        SpireBridge.BuildEventLine(
            line: text, level: level, source: source, phase: "capture", capture: capture
        )
    }

    /// One capture payload, decoded from the JSON the coordinator's `CaptureSnapshot::to_json`
    /// writes — the exact keys, so a rename on either side fails a test rather than the sheet.
    private func payload(
        flow: String = "board",
        stages: [(String, String)],
        complete: Bool = false,
        waiting: Bool? = nil,
        outcome: String? = nil
    ) -> CaptureFlowSnapshot {
        let stagesJSON = stages.map { stage, state in
            """
            {"stage": "\(stage)", "state": "\(state)"}
            """
        }.joined(separator: ",")
        let outcomeJSON = outcome ?? "null"
        let waitingJSON = waiting.map { ", \"waiting\": \($0)" } ?? ""
        let json = """
        {"flow": "\(flow)", "stages": [\(stagesJSON)], "complete": \(complete), "outcome": \(outcomeJSON)\(waitingJSON)}
        """
        return try! JSONDecoder().decode(CaptureFlowSnapshot.self, from: Data(json.utf8))
    }

    @Test("the newest capture round is the one shown")
    func newestCaptureRoundWins() {
        let burst = [
            line("Step 1: platform/validate", source: "board/capture"),
            line("warning: unused variable", source: "build"),
            line("Step 2: platform/write", source: "board/capture"),
        ]
        #expect(CaptureProgressModel.latest(in: burst) == "Step 2: platform/write")
    }

    @Test("a chip capture's rounds are progress too")
    func chipCaptureRoundsAreProgress() {
        let burst = [
            line("Step 1: search/web", source: "chip/capture"),
            line("Step 2: platform/write", source: "chip/capture"),
        ]
        #expect(CaptureProgressModel.latest(in: burst) == "Step 2: platform/write")
    }

    @Test("a component create's rounds are progress too")
    func componentCreateRoundsAreProgress() {
        let burst = [
            line("Step 1: rag/search", source: "component/create"),
            line("Step 2: idf_add_component", source: "component/create"),
        ]
        #expect(CaptureProgressModel.latest(in: burst) == "Step 2: idf_add_component")
    }

    /// An application create writes a composition rather than a platform entry or a component, and
    /// its rounds are the same kind of progress: "Step 2: createProject/ComposeApplication" under
    /// "Working…" is what says the compose door is being called.
    @Test("an application create's rounds are progress too")
    func applicationCreateRoundsAreProgress() {
        let burst = [
            line("Step 1: createProject/BriefApplication", source: "application/create"),
            line("Step 2: createProject/ComposeApplication", source: "application/create"),
        ]
        #expect(
            CaptureProgressModel.latest(in: burst) == "Step 2: createProject/ComposeApplication"
        )
    }

    @Test("a burst with no authoring line shows nothing")
    func nonCaptureBurstShowsNothing() {
        let burst = [
            line("error: expected ';'", level: "error", source: "build"),
            line("✓ 12 tests passed", level: "finished", source: "test"),
        ]
        #expect(CaptureProgressModel.latest(in: burst) == nil)
    }

    @Test("reset forgets the last run's step")
    func resetClearsTheStep() {
        // `latest` is the only state `reset` touches, so no service or drain loop is needed.
        let model = CaptureProgressModel()
        model.reset()
        #expect(model.latest == nil)
        #expect(model.snapshot == nil)
    }

    // MARK: - The capture's flow snapshot (what the stepper draws)

    /// The stepper reads the newest snapshot in the burst, the same way the line does — and a build
    /// line is not an authoring line even when it carries something, so it is not the answer.
    @Test("the newest capture snapshot in a burst is the one the stepper draws")
    func newestSnapshotWins() {
        let early = payload(stages: [("research", "active")])
        let late = payload(
            stages: [("research", "done"), ("chip_validate", "failed")],
            outcome: #"{"kind": "failed", "stage": "chip_validate"}"#
        )
        let burst = [
            line("Step 1: search/web", source: "board/capture", capture: early),
            line("Step 2: platform/validate", source: "board/capture", capture: late),
            line("error: expected ';'", level: "error", source: "build"),
        ]
        #expect(CaptureProgressModel.latestSnapshot(in: burst) == late)
    }

    /// A component or application create emits a line and **no** flow: the stepper must stay out of
    /// the way there, while the one-line status keeps working as it did.
    @Test("an authoring round with no flow shows the line and no stepper")
    func authoringRoundWithoutAFlowHasNoSnapshot() {
        let burst = [
            line("Step 1: rag/search", source: "component/create"),
            line("Step 2: idf_add_component", source: "component/create"),
        ]
        #expect(CaptureProgressModel.latestSnapshot(in: burst) == nil)
        #expect(CaptureProgressModel.latest(in: burst) == "Step 2: idf_add_component")
    }

    @Test("a capture payload decodes its stages in order and labels them the way the log does")
    func payloadDecodesStages() {
        let snapshot = payload(stages: [
            ("research", "done"),
            ("chip_validate", "done"),
            ("chip_write", "done"),
            ("board_validate", "active"),
            ("board_write", "pending"),
            ("profile", "pending"),
        ])
        #expect(snapshot.stages.map(\.stage) == [
            "research", "chip_validate", "chip_write", "board_validate", "board_write", "profile",
        ])
        #expect(snapshot.stages[3].label == "Board validation")
        #expect(snapshot.stages[3].isActive)
        #expect(snapshot.stages[4].isPending)
        #expect(snapshot.verdict == nil)
        #expect(snapshot.summary == "… Board validation")
    }

    /// Where it stopped is the question the stepper exists to answer: the verdict names the stage,
    /// and the refusal under it is the tool's own sentence rather than a paraphrase.
    @Test("a refused flow names the stage it stopped at and shows the refusal verbatim")
    func refusedFlowNamesItsStage() {
        let json = """
        {"flow": "board", "complete": false,
         "outcome": {"kind": "failed", "stage": "chip_validate"},
         "stages": [
           {"stage": "research", "state": "done"},
           {"stage": "chip_validate", "state": "failed",
            "detail": "`target_triple` names another chip",
            "evidence": {"refusals": ["`target_triple` names another chip",
                                      "`cpu` names another target"],
                         "missing": ["architecture.target_triple"],
                         "unconfirmed": [], "schema_error": null, "parse_error": null,
                         "error": null}},
           {"stage": "chip_write", "state": "pending"}
         ]}
        """
        let snapshot = try! JSONDecoder().decode(CaptureFlowSnapshot.self, from: Data(json.utf8))
        #expect(snapshot.verdict == .failed("Chip validation"))
        #expect(snapshot.stages[1].detail == "`target_triple` names another chip")
        #expect(snapshot.stages[1].hiddenDiagnostics == 2)
        #expect(snapshot.summary == "✗ Chip validation: `target_triple` names another chip")
    }

    @Test("a captured flow banners the entry its own write reported")
    func capturedFlowReportsTheEntry() {
        let snapshot = payload(
            stages: [("research", "done"), ("board_validate", "done"), ("board_write", "done")],
            complete: true,
            outcome: #"{"kind": "captured", "id": "my-c6-board"}"#
        )
        #expect(snapshot.verdict == .captured("my-c6-board"))
        #expect(snapshot.summary == "✓ Captured `my-c6-board`")
    }

    /// An unconfirmed fact is a warning: the catalogue accepted the document, so the stage is done
    /// and the flow has no verdict — the amber line is the whole of what it says.
    @Test("unconfirmed facts are a warning on a done stage, never a failure")
    func unconfirmedFactsAreWarnings() {
        let json = """
        {"flow": "board", "complete": false, "outcome": null,
         "stages": [
           {"stage": "board_validate", "state": "done",
            "detail": "1 fact(s) to confirm",
            "evidence": {"refusals": [], "missing": [],
                         "unconfirmed": ["pins.i2c.sda: schematic p.2"],
                         "schema_error": null, "parse_error": null, "error": null}}
         ]}
        """
        let snapshot = try! JSONDecoder().decode(CaptureFlowSnapshot.self, from: Data(json.utf8))
        #expect(snapshot.stages[0].isDone)
        #expect(snapshot.stages[0].warnings == ["pins.i2c.sda: schematic p.2"])
        #expect(snapshot.verdict == nil)
    }

    /// A skipped chip half is not a gap in the stepper: a board whose silicon is already in the
    /// catalogue reads as deliberate, and the stage being worked on is still the one named.
    @Test("a skipped stage does not become the summary's guess")
    func skippedStagesAreNotTheSummary() {
        let snapshot = payload(stages: [
            ("research", "done"),
            ("chip_validate", "skipped"),
            ("chip_write", "skipped"),
            ("board_validate", "done"),
            ("board_write", "active"),
            ("profile", "pending"),
        ])
        #expect(snapshot.stages[2].isSkipped)
        #expect(snapshot.summary == "… Board write")
    }

    /// A capture that stopped to ask ("which board?") is at rest, not running: the stepper says
    /// what it is waiting for instead of leaving a spinner over the person's turn to speak.
    @Test("a flow at rest on a question says so and names no running stage")
    func waitingFlowSaysSo() {
        let snapshot = payload(
            stages: [("research", "done"), ("chip_validate", "pending")],
            waiting: true
        )
        #expect(snapshot.isWaiting)
        #expect(snapshot.verdict == nil)
        #expect(snapshot.summary == "… Waiting for your answer")
    }
}
