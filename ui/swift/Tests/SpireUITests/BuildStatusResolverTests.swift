import Foundation
import Testing
@testable import SpireUI

/// **What the project row says the app's build state is.**
///
/// The build manager records a build and a clean under separate keys and never rewrites one from the
/// other, so after `idf.py fullclean` the last build still reads "succeeded" while the artifacts are
/// gone. These tests pin the rule that turns those two records into the one verdict the project row
/// shows — built, build needed, failed or never built — including the cases that must *not* flip it:
/// a clean older than the build, and a **failed** clean that removed nothing.
@MainActor
struct BuildStatusResolverTests {
    private func status(_ success: Bool, at date: Date?) -> BuildStatus {
        BuildStatus(lastBuild: date, success: success, output: nil, errors: [], durationSecs: nil)
    }

    private let t0 = Date(timeIntervalSince1970: 1_000)
    private let t1 = Date(timeIntervalSince1970: 2_000)

    // MARK: - One target

    @Test("a successful build with no later clean reads as built")
    func aSuccessfulBuildReadsAsBuilt() {
        #expect(BuildStatusResolver.state(build: status(true, at: t0), clean: nil) == .built(last: t0))
    }

    @Test("a failed build with no later clean still reads as failed")
    func aFailedBuildReadsAsFailed() {
        #expect(BuildStatusResolver.state(build: status(false, at: t0), clean: nil) == .failed)
    }

    @Test("nothing built and nothing cleaned reads as never built")
    func nothingAtAllReadsAsNeverBuilt() {
        #expect(BuildStatusResolver.state(build: nil, clean: nil) == .neverBuilt)
    }

    @Test("a successful clean newer than the build means the artifacts are gone")
    func aCleanAfterABuildNeedsOne() {
        let state = BuildStatusResolver.state(build: status(true, at: t0), clean: status(true, at: t1))
        #expect(state == .needsBuild)
    }

    @Test("a clean older than the build cannot invalidate a newer build")
    func anOldCleanLeavesTheBuildStanding() {
        let state = BuildStatusResolver.state(build: status(true, at: t1), clean: status(true, at: t0))
        #expect(state == .built(last: t1))
    }

    @Test("a failed clean removed nothing and must not flag a build as needed")
    func aFailedCleanIsIgnored() {
        let state = BuildStatusResolver.state(build: status(true, at: t0), clean: status(false, at: t1))
        #expect(state == .built(last: t0))
    }

    @Test("a clean with no build behind it still leaves the target needing a build")
    func aCleanWithNoBuildNeedsOne() {
        #expect(BuildStatusResolver.state(build: nil, clean: status(true, at: t1)) == .needsBuild)
    }

    @Test("a failed build newer than a clean is a failure, not a build owed")
    func aFailedBuildAfterACleanIsStillFailed() {
        let state = BuildStatusResolver.state(build: status(false, at: t1), clean: status(true, at: t0))
        #expect(state == .failed)
    }

    // MARK: - The whole app

    @Test("a failure dominates the app's verdict")
    func aFailureDominates() {
        let state = BuildStatusResolver.aggregate([.built(last: t0), .failed, .needsBuild])
        #expect(state == .failed)
    }

    @Test("a cleaned or never-built platform means the app needs a build")
    func anUnbuiltPlatformNeedsABuild() {
        #expect(BuildStatusResolver.aggregate([.built(last: t0), .needsBuild]) == .needsBuild)
        #expect(BuildStatusResolver.aggregate([.built(last: t0), .neverBuilt]) == .needsBuild)
    }

    @Test("all built reads built, dated by the most recent run")
    func allBuiltUsesTheLatestRun() {
        #expect(BuildStatusResolver.aggregate([.built(last: t0), .built(last: t1)]) == .built(last: t1))
    }

    @Test("nothing to aggregate reads as never built")
    func anEmptyAggregateIsNeverBuilt() {
        #expect(BuildStatusResolver.aggregate([]) == .neverBuilt)
    }

    // MARK: - What the row says

    @Test("the labels say the state plainly")
    func labelsSayTheState() {
        #expect(AppBuildState.needsBuild.label == "Build needed")
        #expect(AppBuildState.failed.label == "Build failed")
        #expect(AppBuildState.neverBuilt.label == "Never built")
        // A record with no timestamp still says built — it just cannot say when.
        #expect(AppBuildState.built(last: nil).label == "Built")
    }

    @Test("each state has its own glyph")
    func eachStateHasAGlyph() {
        #expect(AppBuildState.needsBuild.symbol == "exclamationmark.triangle.fill")
        #expect(AppBuildState.failed.symbol == "xmark.circle.fill")
        #expect(AppBuildState.built(last: t0).symbol == "checkmark.circle.fill")
        #expect(AppBuildState.neverBuilt.symbol == "circle.dashed")
    }

    // MARK: - Which keys an app's verdict is made of

    private func subproject(
        _ name: String,
        kind: SubprojectKind = .project,
        buildSystem: String = "Meson",
        path: String = "",
        structure: String = "native",
        platformTargets: [String] = [],
        buildTargets: [BuildTarget] = []
    ) -> SubprojectInfo {
        SubprojectInfo(
            name: name, kind: kind, buildSystem: buildSystem, path: path, language: "C++",
            platformTargets: platformTargets, buildTargets: buildTargets, structure: structure
        )
    }

    private func project(_ subprojects: [SubprojectInfo], root: String = "/tmp/proj") -> ProjectInfo {
        ProjectInfo(
            name: "proj", root: root, languages: ["C++": 1], buildSystems: ["Meson"],
            architecture: "native", subprojects: subprojects, fileTree: nil
        )
    }

    @Test("an ESP-IDF application's state is keyed by its path alone, because a chip is not a target name")
    func anIDFApplicationIsKeyedByItsPathAlone() {
        let idf = subproject(
            "sen66-reader", buildSystem: "idf.py", structure: "idf_application",
            platformTargets: ["esp32c6"]
        )
        #expect(BuildStatusResolver.keys(for: project([idf])) == [
            BuildStatusResolver.Key(path: "/tmp/proj", target: nil),
        ])
    }

    @Test("an ESP-IDF application that declares no chip gets no badge, because no build can run")
    func anIDFApplicationWithNoChipHasNoKeys() {
        let idf = subproject("sen66-reader", buildSystem: "idf.py", structure: "idf_application")
        #expect(BuildStatusResolver.keys(for: project([idf])).isEmpty)
    }

    @Test("a Meson project is keyed per target, under the subproject's absolute path")
    func aMesonProjectIsKeyedPerTarget() {
        let meson = subproject(
            "app", buildSystem: "Meson", path: "firmware",
            buildTargets: [
                BuildTarget(name: "app-rpi5", kind: ["executable"], platform: "rpi5"),
                BuildTarget(name: "app-host", kind: ["executable"], platform: "host"),
            ]
        )
        #expect(BuildStatusResolver.keys(for: project([meson])) == [
            BuildStatusResolver.Key(path: "/tmp/proj/firmware", target: "app-rpi5"),
            BuildStatusResolver.Key(path: "/tmp/proj/firmware", target: "app-host"),
        ])
    }

    @Test("components and build-system-less subprojects contribute no keys")
    func nonBuildableSubprojectsContributeNothing() {
        let component = subproject("sen66", kind: .component, buildSystem: "idf.py")
        let plain = subproject("docs", kind: .directory, buildSystem: "")
        #expect(BuildStatusResolver.keys(for: project([component, plain])).isEmpty)
    }
}
