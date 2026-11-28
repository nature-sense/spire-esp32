import Foundation
import Observation

/// The **authoring** progress line shown under the composer while a board capture, a chip capture
/// or a component create runs.
///
/// An authoring flow is one long request — research, validate, write, validate, write, reload (or,
/// for a component, research and add) — and while it runs the transcript is silent. The coordinator
/// emits one activity line per tool round, stamped with the flow that is running
/// (`board/capture`, `chip/capture` or `component/create`), onto the build-event log, so this reads
/// the same stream the right pane's activity log reads, from the same `sharedBuildService`, and
/// keeps only the newest such line. An ordinary chat emits none, so `latest` stays nil and the chat
/// shows nothing extra.
///
/// It is a subscriber like any other: the drain loop is single and every handler gets a copy, so
/// attaching this never steals lines from the build or activity log.
@MainActor
@Observable
final class CaptureProgressModel {
    /// The newest line from the capture's own activity source, or nil when none has arrived.
    private(set) var latest: String?

    private var service: BuildService?
    private var token: UUID?

    /// Set when the view goes away before the subscription is attached — the attach completes on
    /// the service's actor, so `token` may still be nil when `stop()` runs. Mirrors
    /// `ActivityLogViewModel`, so a handler cannot outlive the view it was made for.
    private var cancelling = false

    /// The activity sources an authoring round is stamped with by the coordinator. One list so the
    /// chat, the tests and the coordinator cannot drift apart on what "a progress line" means.
    nonisolated static let authoringSources = [
        "board/capture", "chip/capture", "component/create", "application/create",
    ]

    /// The newest authoring line in a burst, or nil when the burst carries none.
    ///
    /// `nonisolated` because it runs inside the service's `@Sendable` handler, which is not on the
    /// main actor; it reads only its argument and a constant, so it needs no isolation. Pure, so
    /// the filter is pinned by a test rather than only exercised through a live drain loop — and so
    /// the chat and any future reader agree on what "an authoring line" means.
    ///
    /// The sources are the ones the coordinator stamps on a round: `board/capture`,
    /// `chip/capture` and `component/create`.
    nonisolated static func latest(in incoming: [SpireBridge.BuildEventLine]) -> String? {
        incoming
            .last(where: { authoringSources.contains($0.source ?? "") })?
            .line
    }

    /// Subscribe to the shared build/activity stream. Idempotent: a re-appearing view does not
    /// attach a second handler.
    func start(using service: BuildService) {
        guard token == nil else { return }
        self.service = service
        cancelling = false
        // `self` is held for the attach — deliberately, and now said out loud: the token must be
        // recorded (or the handler removed again) even when the view goes away mid-attach, so the
        // model outlives the view by that one round trip. Spelled out because the handler below
        // captures `self` weakly, and Swift warns when the two ownerships disagree.
        Task { [self] in
            let token = await service.startEventConsumer { [weak self] incoming in
                // Only a capture's own rounds are progress worth showing here; a build's lines
                // belong to the build log, not this one-line status.
                guard let line = Self.latest(in: incoming) else {
                    return
                }
                // `deliver` already hops to the MainActor; the hop is restated to satisfy the
                // isolation checker on the @Sendable closure, as `ActivityLogViewModel` does.
                Task { @MainActor [weak self] in
                    self?.latest = line
                }
            }
            if cancelling {
                await service.removeEventConsumer(token)
                return
            }
            self.token = token
        }
    }

    /// Detach this view's handler. The drain loop stops only when nobody is listening.
    func stop() {
        cancelling = true
        guard let token, let service else { return }
        self.token = nil
        Task { await service.removeEventConsumer(token) }
    }

    /// Forget the last run's line — called when a fresh turn begins, so a new capture never opens
    /// showing the previous one's final step.
    func reset() {
        latest = nil
    }
}
