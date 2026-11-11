import Foundation
import Testing
@testable import SpireUI

/// **What a build says when it is done, and what it refuses to say.**
///
/// The verdict is the exit status. An ESP-IDF build prints kconfig warnings and still succeeds, and
/// in a project this app generates there is no editor to open and no line to change — so the banner
/// and the chat carry the verdict and the errors, and never a successful run's warnings. The build
/// log keeps them, because that is what a log is for; these tests pin the split, and the
/// classification of a run that streams no per-line events.
@MainActor
struct BuildSurfacingTests {
    private func event(_ line: String, level: String) -> SpireBridge.BuildEventLine {
        SpireBridge.BuildEventLine(line: line, level: level)
    }

    @Test("a successful build shows its verdict and counts its warnings without repeating them")
    func aSuccessfulBuildDoesNotRepeatItsWarnings() {
        let events = [
            event("<choice TINYUSB_NET_MODE> defined with type unknown", level: "warning"),
            event("[571/1032] Building CXX object app.cpp.obj", level: "compiling"),
            event("Finished /tmp/sen66-reader in 41.3s", level: "finished"),
        ]
        let summary = BuildSurfacing.summary(
            verb: "Build", success: true, durationSecs: 41.3, events: events
        )

        #expect(summary.headline == "✅ Build succeeded")
        #expect(summary.bannerText.contains("✅ Build succeeded"))
        #expect(
            !summary.bannerText.contains("TINYUSB_NET_MODE"),
            "a warning is logged, not shouted"
        )
        #expect(summary.bannerText.contains("1 warning — logged, nothing to fix"))
        #expect(!summary.chatContent.contains("TINYUSB_NET_MODE"))
    }

    @Test("a failed build surfaces the errors that say why")
    func aFailedBuildSurfacesItsErrors() {
        let events = [
            event("warning: about something else", level: "warning"),
            event("/src/main.cpp:12:5: error: 'foo' was not declared in this scope", level: "error"),
        ]
        let summary = BuildSurfacing.summary(
            verb: "Build", success: false, durationSecs: 3.2, events: events
        )

        #expect(summary.headline == "❌ Build failed")
        #expect(summary.bannerText.contains("was not declared in this scope"))
        #expect(summary.chatContent.contains("was not declared in this scope"))
        #expect(!summary.bannerText.contains("about something else"))
    }

    @Test("a failure with no error line points at the log instead of pretending there is none")
    func aFailureWithNoErrorLinesPointsAtTheLog() {
        let summary = BuildSurfacing.summary(
            verb: "Build", success: false, durationSecs: nil,
            events: [event("something", level: "info")]
        )
        #expect(summary.headline == "❌ Build failed")
        #expect(summary.bannerDetail.joined().contains("open the build log"))
    }

    @Test("a run that refused before it started surfaces its refusal, not an empty failure")
    func aRefusalIsASurfacedError() {
        let refusal = "main/CMakeLists.txt REQUIRES 'sht20', which is not a component of this project"
        let summary = BuildSurfacing.summary(
            verb: "Build", success: false, durationSecs: nil, events: [], error: refusal
        )
        #expect(summary.bannerText.contains("which is not a component"))
        #expect(summary.chatContent.contains("which is not a component"))
        #expect(!summary.bannerText.contains("open the build log"))
    }

    @Test("a module that streams no lines still never calls a successful run's warning an error")
    func aFallbackNeverMakesAWarningAnError() {
        let output = "CMake Warning at Kconfig:12 (message):\n"
            + "<choice TINYUSB_NET_MODE> defined with type unknown\n"
        let lines = BuildSurfacing.fallbackEvents(output: output, success: true)

        #expect(lines.contains(where: { $0.level == "warning" && $0.line.contains("TINYUSB_NET_MODE") }))
        #expect(lines.allSatisfy({ $0.level != "error" }))
    }

    @Test("a failed run's reason survives the fallback")
    func aFallbackKeepsAFailuresReason() {
        let lines = BuildSurfacing.fallbackEvents(
            output: "ninja: build stopped: subcommand failed.\n", success: false
        )
        #expect(lines.contains(where: { $0.level == "error" && $0.line.contains("build stopped") }))
    }
}
