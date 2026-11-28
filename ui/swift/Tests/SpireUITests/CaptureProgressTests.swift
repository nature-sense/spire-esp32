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
        source: String?
    ) -> SpireBridge.BuildEventLine {
        SpireBridge.BuildEventLine(line: text, level: level, source: source, phase: "capture")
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
    }
}
