import Foundation
import Observation

/// Container view model for the build panel. Owns the async build lifecycle and
/// the live event stream, exposing a single `LoadingState` the view switches on.
/// The view stays a pure presenter — no async code in the View struct.
@MainActor
@Observable
final class BuildPanelViewModel {
    /// The domain service. Injected (defaulted) so tests/previews can substitute
    /// a mock backend.
    let service: BuildService

    /// Current build/lint/fix/test lifecycle state.
    var state: LoadingState<BuildToolResult> = .idle

    /// Live build event lines streamed from the Rust side (async push, no polling).
    var liveEvents: [SpireBridge.BuildEventLine] = []

    /// The tool currently running (e.g. "build_build"), nil when idle.
    var runningTool: String?

    /// This panel's subscription to the shared event stream. Kept so `stopEventConsumer` detaches
    /// only this panel — the activity log reads the same service and must keep its own handler.
    private var eventToken: UUID?

    init(service: BuildService) {
        self.service = service
    }

    /// Begin consuming the live-event stream. Idempotent per panel: the service starts its single
    /// drain loop on the first subscriber and shares every line with the rest.
    func startEventConsumer() {
        guard eventToken == nil else { return }
        // `self` held for the attach so the token is recorded; stated explicitly to agree with the
        // weak capture in the handler below, as `CaptureProgressModel` and `ActivityLogViewModel` do.
        Task { [service, self] in
            let token = await service.startEventConsumer { lines in
                // BuildService.deliver already runs its handler on the MainActor,
                // but the closure is @Sendable, so hop explicitly to satisfy
                // Swift's actor isolation checker.
                Task { @MainActor [weak self] in
                    self?.liveEvents.append(contentsOf: lines)
                }
            }
            self.eventToken = token
        }
    }

    /// Detach this panel's handler (e.g. on view disappear). The stream keeps running for whoever
    /// else is listening.
    func stopEventConsumer() {
        guard let token = eventToken else { return }
        eventToken = nil
        Task { [service] in
            await service.removeEventConsumer(token)
        }
    }

    /// Run a build tool with proper lifecycle state transitions:
    /// idle → loading → success/failure.
    func runTool(_ tool: String, path: String, language: String = "Rust", package: String? = nil, platform: String? = nil, target: String? = nil, prompt: String? = nil) async {
        runningTool = tool
        state = .loading
        liveEvents = []

        do {
            let result = try await service.runTool(tool, path: path, language: language, package: package, platform: platform, target: target, prompt: prompt)
            // The classified lines arrive on `buildEvents`: the Rust side reads the run's output
            // into severities now (`build::output_classify`), so a warning in a successful run is a
            // warning and a failed run's reason is an error. Only a module that streams no per-line
            // events leaves just the verdict line — and only then does `output` need reading, so the
            // log is not shown twice and a warning is not re-added as information.
            var lines = result.buildEvents
            if !lines.contains(where: { $0.level != "finished" }) {
                lines.append(contentsOf: BuildSurfacing.fallbackEvents(
                    output: result.output, success: result.success
                ))
            }
            liveEvents = lines
            state = .success(result)
        } catch {
            state = .failure(error)
        }
        runningTool = nil
    }

    /// True whenever a build tool is in flight (drives the spinner/header).
    var isRunning: Bool {
        runningTool != nil || state.isLoading
    }
}