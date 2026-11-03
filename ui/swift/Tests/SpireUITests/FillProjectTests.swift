import Testing
import Foundation
@testable import SpireUI

/// A transport failure the bridge can report, with the message `localizedDescription` returns.
private struct StubTransportError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

/// A `UIBackend` whose `createProject/Fill` reply is scripted, so the bridge's failure path can be
/// checked without an LLM, a server or an actor system. What is under test is only that a reason
/// survives the trip: the core's `{"error": …}` text is the sole thing that lets the sheet say what
/// went wrong instead of "no plan".
private final class FillBackend: UIBackend, @unchecked Sendable {
    var isAvailable: Bool { true }

    /// The reply `createProject/Fill` answers with.
    var fillReply: String = #"{"error":"LLM unavailable"}"#
    /// When set, `send` throws it rather than answering — the unreachable-core case.
    var transportError: Error?

    func send(_ data: Data) async throws -> Data {
        if let transportError {
            throw transportError
        }
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        if object?["method"] as? String == "createProject/Fill" {
            return Data(fillReply.utf8)
        }
        return Data(#"{"success":true}"#.utf8)
    }

    func waitForEvent(timeoutMs: UInt32) -> String? { nil }
    func drainBuildEvents() -> String? { nil }
    func waitForBuildEvent(timeoutMs: UInt32) -> String? { nil }
}

/// A spec with nothing in it beyond the keys the decoder requires — the fill's subject is the
/// reply, not the tree.
private func emptyScaffoldSpec() throws -> ScaffoldSpec {
    let json = """
    {"structural_files":[],"fill_roots":[],"dependency_sections":[],"platform_targets":[],
     "build_system":"cmake","structure":"native","embedded":true}
    """
    return try JSONDecoder().decode(ScaffoldSpec.self, from: Data(json.utf8))
}

/// **The reason, not a bare `nil`.** Every failed fill used to return `nil`, so the sheet could only
/// say "the fill returned no plan" — equally true of an unreachable server, a missing key and an
/// undecodable answer, and useful for none of them. The core's own sentence is what has to arrive.
@Test("fillProject returns the core's own reason, not a bare nil")
@MainActor
func fillProjectSurfacesCoreError() async throws {
    let backend = FillBackend()
    let reason = "LLM unavailable — the project creator is not connected to the LLM service "
        + "(wiring, not a missing API key)."
    backend.fillReply = try String(
        decoding: JSONSerialization.data(withJSONObject: ["error": reason]),
        as: UTF8.self
    )
    let bridge = SpireBridge(backend: backend)

    let fill = await bridge.fillProject(
        goal: "blink an LED",
        root: "/tmp/blink",
        spec: try emptyScaffoldSpec()
    )

    #expect(fill.plan == nil)
    #expect(fill.error == reason)
}

/// A failure that never reached the core still has a reason — the transport's — and it is reported
/// rather than replaced by a generic one.
@Test("fillProject reports a transport failure")
@MainActor
func fillProjectReportsTransportFailure() async throws {
    let backend = FillBackend()
    backend.transportError = StubTransportError(message: "The network connection was lost.")
    let bridge = SpireBridge(backend: backend)

    let fill = await bridge.fillProject(
        goal: "blink an LED",
        root: "/tmp/blink",
        spec: try emptyScaffoldSpec()
    )

    #expect(fill.plan == nil)
    #expect(fill.error == "The network connection was lost.")
}

/// The error check runs *before* the decode, so it must not cost the happy path: a real plan still
/// decodes and comes back with no error.
@Test("fillProject still returns a plan")
@MainActor
func fillProjectReturnsPlan() async throws {
    let backend = FillBackend()
    backend.fillReply = """
    {"goal":"blink an LED","language":"c","root_dir":"/tmp/blink","steps":[],"is_template":false}
    """
    let bridge = SpireBridge(backend: backend)

    let fill = await bridge.fillProject(
        goal: "blink an LED",
        root: "/tmp/blink",
        spec: try emptyScaffoldSpec()
    )

    #expect(fill.error == nil)
    #expect(fill.plan?.goal == "blink an LED")
    #expect(fill.plan?.steps.isEmpty == true)
}
