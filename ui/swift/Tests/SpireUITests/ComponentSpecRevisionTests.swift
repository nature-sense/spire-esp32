import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that records the one command a revision sends and answers from a script.
///
/// The subject here is the **structure of the request**: the core reads `part`/`bus`/`address` as one
/// statement about a device, so which of the three keys are *present* decides whether a device is
/// written, cleared, or left alone. That is a fact about the dictionary the bridge builds, and it is
/// invisible to a test that only checks the reply — which is why the backend keeps the params.
private final class RevisionBackend: UIBackend, @unchecked Sendable {
    var isAvailable: Bool { true }

    /// What `idf-component/spec` answers with.
    var reply = #"{"component":"sps30","source":"filled","changed":true,"spec":"description: …"}"#
    /// Every command the bridge sent, in order.
    private(set) var calls: [(method: String, params: [String: Any])] = []

    func send(_ data: Data) async throws -> Data {
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        if let method = object?["method"] as? String {
            calls.append((method, object?["params"] as? [String: Any] ?? [:]))
        }
        return Data(reply.utf8)
    }

    func waitForEvent(timeoutMs: UInt32) -> String? { nil }
    func drainBuildEvents() -> String? { nil }

/// **A revision that says nothing about the device leaves it exactly as it was.**
///
/// The core states any of `part`/`bus`/`address` being *present* as "the device is being stated", and
/// `part` alone decides it — so a key sent as null would clear a device nobody asked to clear. The
/// bridge builds the args by hand for this reason, and this is the assertion that keeps it that way:
/// no device in the call, no device key in the request.
@Test("A revision with no part sends none of the device's three keys")
@MainActor
func revisionWithoutPartSendsNoDeviceKeys() async throws {
    let backend = RevisionBackend()
    let bridge = SpireBridge(backend: backend)

    let (result, error) = await bridge.reviseComponentSpec(
        root: "/libraries/spire-idf",
        name: "sps30",
        description: "Read PM2.5 over I2C.",
        invariants: ["a failed checksum is a reading, not an exception"],
        roles: ["sensing.particulate"]
    )

    #expect(error == nil)
    #expect(result?["component"] as? String == "sps30")
    #expect(backend.calls.count == 1)
    let call = try #require(backend.calls.first)
    // The dashed name is the sheet's door: the coordinator picks the store (`component_graph_for`),
    // so the revision lands where this pane reads rather than in the project graph.
    #expect(call.method == "idf-component/spec")
    #expect(call.params["root"] as? String == "/libraries/spire-idf")
    #expect(call.params["name"] as? String == "sps30")
    #expect(call.params["description"] as? String == "Read PM2.5 over I2C.")
    #expect(call.params["invariants"] as? [String]
            == ["a failed checksum is a reading, not an exception"])
    #expect(call.params["roles"] as? [String] == ["sensing.particulate"])
    // Absent, not null: any of the three would be read as a statement about the device.
    #expect(call.params["part"] == nil)
    #expect(call.params["bus"] == nil)
    #expect(call.params["address"] == nil)
}

    func waitForBuildEvent(timeoutMs: UInt32) -> String? { nil }
}


/// **A driver's device is stated whole, and an empty part means "no device".**
///
/// The form states the three together, so an empty part is a person saying the component has no
/// device — not silence about one. Sending all three (the empty ones as empty strings) is what makes
/// that distinction survive the trip; sending only the non-empty ones would leave a stale address
/// beside a cleared part.
@Test("A driver's device is stated as three keys, empty part included")
@MainActor
func revisionStatesTheDeviceWhole() async throws {
    let backend = RevisionBackend()
    let bridge = SpireBridge(backend: backend)

    let (_, error) = await bridge.reviseComponentSpec(
        root: "/libraries/spire-idf",
        name: "sps30",
        description: "Read PM2.5 over I2C.",
        part: "sps30",
        bus: "i2c",
        address: "0x69"
    )

    #expect(error == nil)
    let call = try #require(backend.calls.first)
    #expect(call.params["part"] as? String == "sps30")
    #expect(call.params["bus"] as? String == "i2c")
    #expect(call.params["address"] as? String == "0x69")

    let cleared = RevisionBackend()
    let second = SpireBridge(backend: cleared)
    _ = await second.reviseComponentSpec(
        root: "/libraries/spire-idf",
        name: "sps30",
        part: "",
        bus: "i2c",
        address: ""
    )
    let clearing = try #require(cleared.calls.first)
    #expect(clearing.params["part"] as? String == "")
    #expect(clearing.params["address"] as? String == "")
}

/// **A refusal is the core's sentence, and it still moves the tick.**
///
/// Nothing of the revision is written — the check runs before the store — but the read it begins with
/// backfills a component that predates the graph, so the record can have moved under a refusal. That
/// is why the tick moves before the answer is read: the rows' dots must describe the store after the
/// backfill, not before it.
@Test("A refused revision surfaces the core's reason and still bumps the tick")
@MainActor
func refusedRevisionSurfacesTheReason() async throws {
    let backend = RevisionBackend()
    backend.reply = #"{"error":"idf_component_spec: 'sensing.mineral' is not a capability path"}"#
    let bridge = SpireBridge(backend: backend)
    let before = bridge.componentStatusTick

    let result = await bridge.reviseComponentSpec(
        root: "/libraries/spire-idf",
        name: "sps30",
        roles: ["sensing.mineral"]
    )

    #expect(result.0 == nil)
    #expect(result.1 == "idf_component_spec: 'sensing.mineral' is not a capability path")
    #expect(bridge.componentStatusTick == before + 1)
}

/// **The card's text becomes the core's list without a blank entry in it.**
///
/// A text view gives back whatever was typed, including the trailing newline a person leaves and the
/// blank line between two paragraphs. An empty line is not an invariant, and an empty role path is
/// what the core refuses as a misspelling — so the split happens here, and the empty entries are
/// dropped rather than sent on to be refused as if they had been meant.
@Test("One invariant per line and one role per comma, trimmed, with nothing empty sent on")
func contractTextSplitsIntoEntries() {
    #expect(ComponentContractEditor.lines(
        "  a failed checksum is a reading, not an exception\n\n  the window is whole\n"
    ) == ["a failed checksum is a reading, not an exception", "the window is whole"])
    #expect(ComponentContractEditor.terms(
        " sensing.particulate ,sensing.temperature, ,"
    ) == ["sensing.particulate", "sensing.temperature"])
    // A card someone emptied is an empty list, not one empty entry.
    #expect(ComponentContractEditor.lines(" \n \n").isEmpty)
    #expect(ComponentContractEditor.terms("").isEmpty)
}

/// **A bus the picker does not name is still a segment on it.**
///
/// The core asks only that a device's bus say something — it lower-cases the word and stores it — so
/// the shipped `sd_card` is a driver on `sdmmc`. A picker tagged `i2c`/`spi`/`uart` opens on a
/// selection that matches none of its tags, which draws **no** segment selected: the pane would be
/// unable to show the bus the record states, and the first click would rewrite it. The recorded word
/// is offered beside the named three instead, and a record that states no bus grows no empty segment.
@Test("The recorded bus is offered even when the picker does not name it")
func recordedBusIsOfferedAsItsOwnSegment() {
    // The three the picker names stay exactly as they are — this is not a reordering of the common
    // case but an addition for the uncommon one.
    #expect(ComponentContractEditor.busChoices("i2c") == ["i2c", "spi", "uart"])
    #expect(ComponentContractEditor.busChoices("spi") == ["i2c", "spi", "uart"])
    #expect(ComponentContractEditor.busChoices("sdmmc") == ["i2c", "spi", "uart", "sdmmc"])
    // A record that states no bus is a problem the pane reports elsewhere; it must not become a
    // nameless fourth segment here.
    #expect(ComponentContractEditor.busChoices("") == ["i2c", "spi", "uart"])
    // The labels are what a person reads: the familiar names for the three, the record's own word
    // for anything else — `SDMMC` would be a spelling the record does not have.
    #expect(ComponentContractEditor.busLabel("i2c") == "I²C")
    #expect(ComponentContractEditor.busLabel("sdmmc") == "sdmmc")
}
