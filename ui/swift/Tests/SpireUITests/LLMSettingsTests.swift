import Testing
import Foundation
@testable import SpireUI

/// A `UIBackend` that answers from a script instead of the dylib: `config/getAll` returns a canned
/// payload and every `config/set` is recorded, so the bridge's read and write paths can be checked
/// without starting the Rust actor system.
private final class RecordingBackend: UIBackend, @unchecked Sendable {
    var isAvailable: Bool { true }

    /// The payload `config/getAll` answers with.
    var getAllPayload: String = "{}"
    /// The reply every `config/set` answers with.
    var setReply: String = #"{"success":true}"#
    /// Every `config/set` the bridge sent, in order.
    var setCalls: [(key: String, value: String)] = []
    /// The payload `config/listProfiles` answers with.
    var listProfilesPayload: String = #"{"assignment":{},"profiles":[]}"#
    /// The reply `config/saveProfile` answers with.
    var saveProfileReply: String = #"{"success":true}"#
    /// The reply `config/setAssignment` answers with.
    var setAssignmentReply: String = #"{"success":true}"#
    /// The reply `config/setActiveProfile` answers with.
    var setActiveProfileReply: String = #"{"success":true}"#
    /// The reply `config/deleteProfile` answers with.
    var deleteProfileReply: String = #"{"success":true}"#
    /// Every other `config/*` command the bridge sent, in order.
    var profileCalls: [(method: String, params: [String: Any])] = []

    func send(_ data: Data) async throws -> Data {
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        let method = object?["method"] as? String
        if method == "config/set",
           let params = object?["params"] as? [String: Any],
           let key = params["key"] as? String,
           let value = params["value"] as? String {
            setCalls.append((key, value))
            return Data(setReply.utf8)
        }
        if method == "config/getAll" {
            return Data(getAllPayload.utf8)
        }
        if let method, method.hasPrefix("config/") {
            profileCalls.append((method, object?["params"] as? [String: Any] ?? [:]))
            switch method {
            case "config/listProfiles": return Data(listProfilesPayload.utf8)
            case "config/saveProfile": return Data(saveProfileReply.utf8)
            case "config/setAssignment": return Data(setAssignmentReply.utf8)
            case "config/setActiveProfile": return Data(setActiveProfileReply.utf8)
            case "config/deleteProfile": return Data(deleteProfileReply.utf8)
            default: return Data(#"{"success":true}"#.utf8)
            }
        }
        return Data(#"{"success":true}"#.utf8)
    }

    func waitForEvent(timeoutMs: UInt32) -> String? { nil }
    func drainBuildEvents() -> String? { nil }
    func waitForBuildEvent(timeoutMs: UInt32) -> String? { nil }
}

/// **The settings sheet's read direction.** The sheet shows the base profile — the one the agent
/// loop, chat and tools use — and that is exactly what `config/getAll` returns under its flat
/// `deepseek.*` keys. The endpoint and the model are what decide whether the core talks to any
/// server at all, and the budget and temperature now belong to the profile, so all four are pinned
/// against the exact keys the core writes.
@Test("fetchLlmConfig reads the base profile's endpoint, model, budget and temperature")
@MainActor
func fetchLlmConfigReadsEndpointModelBudgetAndTemperature() async throws {
    let backend = RecordingBackend()
    backend.getAllPayload = """
    {"config":{
      "deepseek.api_url":"http://10.0.10.131:8000/v1/chat/completions",
      "deepseek.api_key":"local-rapid-mlx",
      "deepseek.model":"qwen3.5-4b-4bit",
      "deepseek.max_tokens":"10000",
      "deepseek.temperature":"0.2",
      "tavily.api_key":"tvly-test"
    }}
    """
    let bridge = SpireBridge(backend: backend)

    await bridge.fetchLlmConfig()

    #expect(bridge.llmConfig.apiUrl == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(bridge.llmConfig.model == "qwen3.5-4b-4bit")
    #expect(bridge.llmConfig.maxTokens == "10000")
    #expect(bridge.llmConfig.temperature == "0.2")
    #expect(bridge.llmConfig.apiKey == "local-rapid-mlx")
    #expect(bridge.llmConfig.tavilyApiKey == "tvly-test")
}

/// **Every key, not just the endpoint.** A save that silently skips the model would leave the agent
/// loop on whatever was there before, so both the count and each value are asserted — the count is
/// what catches a writer that gained a key without the assertions gaining one.
@Test("saveLlmConfig writes every key of the base profile")
@MainActor
func saveLlmConfigWritesAllKeys() async throws {
    let backend = RecordingBackend()
    let bridge = SpireBridge(backend: backend)
    let config = LLMConfig(
        apiUrl: "http://10.0.10.131:8000/v1/chat/completions",
        apiKey: "local-rapid-mlx",
        model: "qwen3.5-4b-4bit",
        maxTokens: "10000",
        temperature: "0.2",
        disableThinking: "true",
        disableRepetitionPenalties: "true",
        tavilyApiKey: "tvly-test"
    )

    let saved = await bridge.saveLlmConfig(config)

    #expect(saved)
    #expect(backend.setCalls.count == 8)
    let byKey = Dictionary(uniqueKeysWithValues: backend.setCalls.map { ($0.key, $0.value) })
    #expect(byKey["deepseek.api_url"] == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(byKey["deepseek.api_key"] == "local-rapid-mlx")
    #expect(byKey["deepseek.model"] == "qwen3.5-4b-4bit")
    #expect(byKey["deepseek.max_tokens"] == "10000")
    #expect(byKey["deepseek.temperature"] == "0.2")
    #expect(byKey["deepseek.disable_thinking"] == "true")
    #expect(byKey["deepseek.disable_repetition_penalties"] == "true")
    #expect(byKey["tavily.api_key"] == "tvly-test")
}

/// **The cache the sheet reopens on.** `LLMSettingsView` shows `bridge.llmConfig` instead of
/// re-reading the core, so a save that wrote the store and left the cache stale handed the next
/// open the URL from *before* the save. From outside that is indistinguishable from "the new value
/// is not persisted" — the file had it, the sheet did not.
@Test("saveLlmConfig refreshes the cached config")
@MainActor
func saveLlmConfigRefreshesCache() async throws {
    let backend = RecordingBackend()
    let bridge = SpireBridge(backend: backend)
    #expect(bridge.llmConfig.apiUrl == "https://api.deepseek.com/v1/chat/completions")

    let config = LLMConfig(
        apiUrl: "http://10.0.10.131:8000/v1/chat/completions",
        apiKey: "local-rapid-mlx",
        model: "qwen3.5-4b-4bit",
        tavilyApiKey: "tvly-test"
    )

    let saved = await bridge.saveLlmConfig(config)

    #expect(saved)
    #expect(bridge.llmConfig.apiUrl == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(bridge.llmConfig.apiKey == "local-rapid-mlx")
    #expect(bridge.llmConfig.model == "qwen3.5-4b-4bit")
}

/// The other half of the same rule: a write the core rejected must not be adopted, or the sheet
/// would show a saved URL that no request will ever use.
@Test("a rejected save leaves the cached config alone")
@MainActor
func rejectedSaveKeepsCachedConfig() async throws {
    let backend = RecordingBackend()
    backend.setReply = #"{"success":false}"#
    let bridge = SpireBridge(backend: backend)
    let before = bridge.llmConfig.apiUrl

    let saved = await bridge.saveLlmConfig(LLMConfig(apiUrl: "http://elsewhere:8000/v1/chat/completions"))

    #expect(saved == false)
    #expect(bridge.llmConfig.apiUrl == before)
}

/// The wire names are the contract between Swift's properties and the core's `deepseek.*`
/// namespace; a rename on either side would decode to defaults rather than fail, so the emitted
/// keys are asserted directly rather than inferred from a round trip succeeding.
@Test("LLMConfig round-trips through the deepseek.* wire keys")
func llmConfigCodableRoundTrip() throws {
    let config = LLMConfig(
        apiUrl: "http://10.0.10.131:8000/v1/chat/completions",
        apiKey: "local-rapid-mlx",
        model: "qwen3.5-4b-4bit",
        maxTokens: "10000",
        temperature: "0.2",
        tavilyApiKey: "tvly-test"
    )

    let data = try JSONEncoder().encode(config)
    let object = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    #expect(object["deepseek.api_url"] as? String == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(object["deepseek.model"] as? String == "qwen3.5-4b-4bit")
    #expect(object["deepseek.max_tokens"] as? String == "10000")

    let decoded = try JSONDecoder().decode(LLMConfig.self, from: data)
    #expect(decoded.apiUrl == config.apiUrl)
    #expect(decoded.model == config.model)
    #expect(decoded.temperature == config.temperature)
}

// MARK: - Profiles and the role assignment

/// **The list the settings sheet is built from.** `config/listProfiles` answers with a whole Rust
/// `LlmConfig` per profile (the struct's serde names) plus the `assignment` that says which one each
/// role uses, so the numbers and booleans the core stores have to reach the form as its strings — a
/// `max_tokens` dropped on the way would silently become the default and quietly shrink a big plan's
/// budget — and the three role pointers have to arrive intact.
@Test("fetchLlmProfiles reads the profiles and the role assignment")
@MainActor
func fetchLlmProfilesReadsProfilesAndAssignment() async throws {
    let backend = RecordingBackend()
    backend.listProfilesPayload = """
    {"assignment":{"base":"local","planning":"local-planning","coding":"cloud"},
     "profiles":[
      {"name":"cloud","config":{"api_key":"sk-cloud","model":"deepseek-chat"}},
      {"name":"local","config":{"api_key":"local",
        "api_url":"http://10.0.10.131:8000/v1/chat/completions",
        "model":"qwen3.5-4b-4bit","max_tokens":10000,"temperature":0.2,
        "disable_thinking":true,"disable_repetition_penalties":true}}
    ]}
    """
    let bridge = SpireBridge(backend: backend)

    await bridge.fetchLlmProfiles()

    #expect(bridge.llmAssignment.base == "local")
    #expect(bridge.llmAssignment.planning == "local-planning")
    #expect(bridge.llmAssignment.coding == "cloud")
    #expect(bridge.llmProfiles.map(\.name) == ["cloud", "local"])
    let local = try #require(bridge.llmProfiles.last)
    #expect(local.config.apiUrl == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(local.config.apiKey == "local")
    #expect(local.config.model == "qwen3.5-4b-4bit")
    #expect(local.config.maxTokens == "10000")
    #expect(local.config.temperature == "0.2")
    #expect(local.config.disableThinking == "true")
    #expect(local.config.disableRepetitionPenalties == "true")
    // The sheet marks the profile with the roles using it.
    #expect(bridge.llmAssignment.roles(using: "cloud") == [.coding])
    #expect(bridge.llmAssignment.roles(using: "local") == [.base])
    #expect(bridge.llmAssignment.roles(using: "local-planning") == [.planning])
}

/// **Saving one profile sends the profile the core stores**, under the serde field names and in the
/// types the core holds (the budget as a number, the switches as booleans) — the form's strings are a
/// display detail, not the wire format. The web-search key stays out: it is global, not a property of
/// a model.
@Test("saveLlmProfile sends the name and the core's field names")
@MainActor
func saveLlmProfileSendsNameAndSerdeFields() async throws {
    let backend = RecordingBackend()
    let bridge = SpireBridge(backend: backend)
    let config = LLMConfig(
        apiUrl: "http://10.0.10.131:8000/v1/chat/completions",
        apiKey: "local-rapid-mlx",
        model: "qwen3.5-4b-4bit",
        maxTokens: "10000",
        temperature: "0.2",
        disableThinking: "true",
        disableRepetitionPenalties: "true",
        tavilyApiKey: "tvly-test"
    )

    let saved = await bridge.saveLlmProfile(name: "local", config: config)

    #expect(saved)
    let call = try #require(backend.profileCalls.first)
    #expect(call.method == "config/saveProfile")
    #expect(call.params["name"] as? String == "local")
    let sent = try #require(call.params["config"] as? [String: Any])
    #expect(sent["api_url"] as? String == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(sent["api_key"] as? String == "local-rapid-mlx")
    #expect(sent["model"] as? String == "qwen3.5-4b-4bit")
    #expect(sent["max_tokens"] as? Int == 10000)
    #expect((sent["temperature"] as? Double).map { abs($0 - 0.2) < 1e-6 } == true)
    #expect(sent["disable_thinking"] as? Bool == true)
    #expect(sent["disable_repetition_penalties"] as? Bool == true)
    #expect(sent["tavily.api_key"] == nil)
}

/// **Pointing a role is one RPC and one pointer.** The sheet's picker writes through, and because
/// the core re-resolves all three entries the answer carries the whole assignment — the bridge must
/// adopt the core's version rather than the one it asked for, since only the core knows what
/// repairing a dangling pointer did.
@Test("setLlmAssignment points one role and adopts the core's assignment")
@MainActor
func setLlmAssignmentPointsOneRole() async throws {
    let backend = RecordingBackend()
    // The core answers with the assignment it actually stored: coding was still
    // unassigned and got repaired to the base profile.
    backend.setAssignmentReply = """
    {"success":true,
     "assignment":{"base":"local","planning":"cloud","coding":"local"}}
    """
    let bridge = SpireBridge(backend: backend)

    let assigned = await bridge.setLlmAssignment(role: .planning, name: "cloud")

    #expect(assigned)
    #expect(backend.profileCalls.first?.method == "config/setAssignment")
    #expect(backend.profileCalls.first?.params["role"] as? String == "planning")
    #expect(backend.profileCalls.first?.params["name"] as? String == "cloud")
    #expect(bridge.llmAssignment.planning == "cloud")
    #expect(bridge.llmAssignment.base == "local")
    #expect(bridge.llmAssignment.coding == "local")
}

/// A refused assignment must report failure and leave the picker where it was, or the sheet would
/// show a role pointing at a profile no request uses.
@Test("a refused assignment reports failure and keeps the assignment")
@MainActor
func refusedAssignmentKeepsAssignment() async throws {
    let backend = RecordingBackend()
    backend.setAssignmentReply = #"{"error":"unknown profile: gone"}"#
    let bridge = SpireBridge(backend: backend)
    bridge.llmAssignment.base = "local"

    let assigned = await bridge.setLlmAssignment(role: .base, name: "gone")

    #expect(assigned == false)
    #expect(bridge.llmAssignment.base == "local")
}

/// "Use this configuration everywhere" still means something: the pre-entry store had exactly one
/// active profile for all roles, so the compat RPC points every role at the named one and hands back
/// the config the sheet's cache then opens on. The global web-search key survives the swap.
@Test("setActiveLlmProfile points every role and adopts the returned config")
@MainActor
func setActiveLlmProfilePointsEveryRole() async throws {
    let backend = RecordingBackend()
    backend.setActiveProfileReply = """
    {"success":true,"active":"local",
     "assignment":{"base":"local","planning":"local","coding":"local"},
     "config":{"api_key":"local","model":"qwen3.5-4b-4bit",
       "api_url":"http://10.0.10.131:8000/v1/chat/completions",
       "max_tokens":10000}}
    """
    let bridge = SpireBridge(backend: backend)
    bridge.llmConfig.tavilyApiKey = "tvly-test"

    let activated = await bridge.setActiveLlmProfile(name: "local")

    #expect(activated)
    #expect(bridge.llmAssignment.base == "local")
    #expect(bridge.llmAssignment.planning == "local")
    #expect(bridge.llmAssignment.coding == "local")
    #expect(bridge.llmConfig.apiKey == "local")
    #expect(bridge.llmConfig.model == "qwen3.5-4b-4bit")
    #expect(bridge.llmConfig.maxTokens == "10000")
    #expect(bridge.llmConfig.tavilyApiKey == "tvly-test")
    #expect(backend.profileCalls.first?.method == "config/setActiveProfile")
    #expect(backend.profileCalls.first?.params["name"] as? String == "local")
}

/// The core refuses to delete a profile a role uses, so a refused delete must report failure rather
/// than look done: the sheet keeps the profile in its list.
@Test("a refused profile delete reports failure")
@MainActor
func refusedProfileDeleteReportsFailure() async throws {
    let backend = RecordingBackend()
    backend.deleteProfileReply = #"{"error":"profile local is used by base; assign another first"}"#
    let bridge = SpireBridge(backend: backend)

    let deleted = await bridge.deleteLlmProfile(name: "local")

    #expect(deleted == false)
    #expect(backend.profileCalls.first?.method == "config/deleteProfile")
    #expect(backend.profileCalls.first?.params["name"] as? String == "local")
}

/// **The settings screen's three rows are resolved from the pointers.** Each row shows the model
/// the role's profile serves, and its caption the profile and endpoint, so a role pointing at a
/// name the store no longer has must resolve to *nothing* — "Not assigned" and the role's own
/// description — rather than to a stale model that no request would use.
@Test("profile(for:) resolves a role's pointer against the fetched profiles")
@MainActor
func profileForRoleResolvesPointer() async throws {
    let backend = RecordingBackend()
    backend.listProfilesPayload = """
    {"assignment":{"base":"local","planning":"local-planning","coding":"gone"},
     "profiles":[
      {"name":"local","config":{"api_key":"local",
        "api_url":"http://10.0.10.131:8000/v1/chat/completions",
        "model":"qwen3.5-4b-4bit"}},
      {"name":"local-planning","config":{"api_key":"local",
        "api_url":"http://10.0.10.131:8000/v1/chat/completions",
        "model":"qwen3-27b-4bit"}}
    ]}
    """
    let bridge = SpireBridge(backend: backend)

    await bridge.fetchLlmProfiles()

    #expect(bridge.profile(for: .base)?.name == "local")
    #expect(bridge.profile(for: .base)?.config.apiUrl == "http://10.0.10.131:8000/v1/chat/completions")
    #expect(bridge.model(for: .base) == "qwen3.5-4b-4bit")
    #expect(bridge.model(for: .planning) == "qwen3-27b-4bit")
    // The coding pointer names a profile that is not in the list, so there is no model to show.
    #expect(bridge.profile(for: .coding) == nil)
    #expect(bridge.model(for: .coding).isEmpty)
}

/// Two roles may share one profile, one role may have none, and the labels are the model's name:
/// the screen shows a choice of models, so what it prints above each picker has to say which of
/// the three jobs it is.
@Test("an unassigned role has no model, and each role is labelled by its model")
@MainActor
func unassignedRoleHasNoModel() async throws {
    let backend = RecordingBackend()
    backend.listProfilesPayload = """
    {"assignment":{"base":"local"},
     "profiles":[{"name":"local","config":{"api_key":"local","model":"qwen3.5-4b-4bit"}}]}
    """
    let bridge = SpireBridge(backend: backend)

    await bridge.fetchLlmProfiles()

    #expect(bridge.model(for: .base) == "qwen3.5-4b-4bit")
    #expect(bridge.profile(for: .planning) == nil)
    #expect(bridge.model(for: .planning).isEmpty)
    #expect(bridge.profile(for: .coding) == nil)
    #expect(LLMRole.allCases.map(\.modelTitle)
        == ["Base Model", "Planning Model", "Coding Model"])
}

