import SwiftUI

/// The build state of **one** target (a platform), and the reduction of a project's targets into a
/// single app-level verdict.
///
/// The build manager persists every action under `<kind>.last.<absPath>[.<target>]` — `build` *and*
/// `clean` — with a timestamp and a success flag, but **a clean does not rewrite the build record**:
/// after `idf.py fullclean` the last build still reads "succeeded" while the artifacts are gone. This
/// resolver reads both records and derives what is true now: a **successful** clean newer than the
/// last build removed the artifacts, so the target needs building again. A *failed* clean removed
/// nothing and is ignored — the tree is exactly as the build left it.
///
/// Pure, so the rule is pinned by tests rather than by a live build.
enum AppBuildState: Equatable {
    /// Nothing has been built and nothing has been cleaned.
    case neverBuilt
    /// The artifacts are gone — never built, or a successful clean newer than the last build.
    case needsBuild
    /// The last build failed, and no successful clean has been run since.
    case failed
    /// The last build succeeded and nothing has invalidated it since. `last` is `nil` for a record
    /// that predates timestamps.
    case built(last: Date?)
}

enum BuildStatusResolver {
    /// The state of one target, from its last build and last clean records.
    ///
    /// Only a clean that actually removed the artifacts (`success == true`) can invalidate a build;
    /// a clean that failed left the tree as it was, so it never turns a built target into a stale one.
    static func state(build: BuildStatus?, clean: BuildStatus?) -> AppBuildState {
        let cleanedAt = clean?.success == true ? clean?.lastBuild : nil
        let builtAt = build?.lastBuild

        // A successful clean newer than the last build (or with no build behind it) emptied the
        // artifacts — whatever the build record still says, the target must be built again.
        if let cleanedAt, builtAt.map({ $0 < cleanedAt }) ?? true {
            return .needsBuild
        }
        guard let build else { return .neverBuilt }
        switch build.success {
        case .some(true): return .built(last: builtAt)
        case .some(false): return .failed
        case .none: return .neverBuilt
        }
    }

    /// Fold every target's state into the one verdict the project row shows.
    ///
    /// Failure dominates: one platform that does not build is the fact to lead with. Failing that,
    /// anything still missing a build (cleaned or never built) means the app needs one. Only when
    /// every target is built does the row read "built", dated by the most recent run.
    static func aggregate(_ states: [AppBuildState]) -> AppBuildState {
        if states.isEmpty { return .neverBuilt }
        if states.contains(.failed) { return .failed }
        if states.contains(where: { $0 == .needsBuild || $0 == .neverBuilt }) { return .needsBuild }
        let latest = states.compactMap { state -> Date? in
            if case .built(let date) = state { return date }
            return nil
        }.max()
        return .built(last: latest)
    }

    /// One (path, target) pair whose last build and clean records feed an app's aggregate — the same
    /// pair `store_action_status_with_output` used to write them.
    struct Key: Hashable {
        let path: String
        let target: String?
    }

    /// The keys whose states add up to `project`'s overall verdict.
    ///
    /// An ESP-IDF **application** builds per chip, and the build manager records that run under the
    /// application subproject with **no target** (`build.last.<absPath>`): the chip is a platform
    /// fact held in `platformTargets`, not a name in `targets`, so the manager's
    /// `resolve_status_target` finds nothing to append. Anything else builds per Meson/Cargo
    /// **target**, recorded under `<absPath>.<target>`.
    ///
    /// A project with no platform to build for — an app that declares no chip, an IDF *library* (its
    /// components are built by the application that depends on them), a plain directory — has no
    /// keys, and so no badge: the row then reads exactly as it did before.
    static func keys(for project: ProjectInfo) -> [Key] {
        if let idf = project.subprojects.first(where: { $0.structure == "idf_application" }) {
            guard !idf.platformTargets.isEmpty else { return [] }
            return [Key(path: idf.absolutePath(in: project.root), target: nil)]
        }
        return project.subprojects
            .filter { !$0.buildSystem.isEmpty && $0.kind != .component }
            .flatMap { sub in
                let path = sub.absolutePath(in: project.root)
                return sub.buildTargets.map { Key(path: path, target: $0.name) }
            }
    }
}

extension AppBuildState {
    /// The badge's glyph — dashed when nothing has happened, a warning triangle when the artifacts are
    /// gone, and the same check/cross the per-platform list uses for a finished build.
    var symbol: String {
        switch self {
        case .neverBuilt: return "circle.dashed"
        case .needsBuild: return "exclamationmark.triangle.fill"
        case .failed: return "xmark.circle.fill"
        case .built: return "checkmark.circle.fill"
        }
    }

    /// A short, always-true label for the project row — no build log, no colour, just the state.
    var label: String {
        switch self {
        case .neverBuilt: return "Never built"
        case .needsBuild: return "Build needed"
        case .failed: return "Build failed"
        case .built(let last):
            guard let last else { return "Built" }
            return "Built · \(Self.relative(last))"
        }
    }

    /// The colour the badge and the per-platform dot share: neutral until there is a verdict, a
    /// warning while a build is owed, red for a failure, green for a build that still stands.
    func color(_ theme: AppTheme) -> Color {
        switch self {
        case .neverBuilt: return theme.textTertiary
        case .needsBuild: return .orange
        case .failed: return .red
        case .built: return .green
        }
    }

    private static func relative(_ date: Date) -> String {
        let fmt = RelativeDateTimeFormatter()
        fmt.unitsStyle = .short
        return fmt.localizedString(for: date, relativeTo: Date())
    }
}
