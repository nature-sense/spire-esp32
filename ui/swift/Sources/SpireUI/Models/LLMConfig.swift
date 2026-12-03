import Foundation

/// **One LLM profile: one model connection.**
///
/// A profile is a single model served by a single endpoint with a single key —
/// plus the output budget and sampling settings that belong to *that* model. The
/// core keeps several of these side by side in `llm-profiles.json` and an
/// `assignment` naming the one each role (base / planning / coding) uses, so a
/// local server and a cloud provider can be configured once and mixed per role.
///
/// Nothing here is role-specific: two roles pointed at the same profile send the
/// same model, and what a request carries beyond these fields is what the role
/// means (planning's JSON envelope, for one).
///
/// `Hashable` so [`LLMProfile`] is: a profile is a name plus one of these, and
/// SwiftUI's list/picker wants the pair comparable.
struct LLMConfig: Codable, Hashable {
    /// Which wire this profile speaks: `"openai"` (an HTTP endpoint, the default) or
    /// `"apple_foundation_models"` (the on-device model, no key, reached through the local
    /// helper named by [`apiUrl`]).
    ///
    /// Not in `CodingKeys`: the flat `deepseek.*` store the per-key writer speaks predates
    /// providers, so every entry in it is an HTTP endpoint. It travels in the profile
    /// payload (`corePayload`) instead, which is what the core persists — and carrying it
    /// there is what keeps a save from the settings sheet from turning an on-device profile
    /// back into an HTTP one.
    var provider: String = "openai"
    /// Full URL of an OpenAI-compatible chat-completions endpoint.
    ///
    /// Defaults to DeepSeek; point it at a local server to run offline, e.g.
    /// Rapid-MLX on the LAN: `http://10.0.10.131:8000/v1/chat/completions`.
    /// The core POSTs straight to this URL (it appends no path), so it must
    /// end in `/v1/chat/completions`.
    var apiUrl: String = "https://api.deepseek.com/v1/chat/completions"
    var apiKey: String = ""
    var model: String = "deepseek-chat"
    /// Output-token ceiling for every request this profile serves, persisted as
    /// a string because the config store is string-valued. Per profile so a
    /// planning entry can sit at a local server's ~10,000-token cap while a chat
    /// entry stays at the 4096 default.
    var maxTokens: String = "4096"
    /// Sampling temperature for every request this profile serves. A planning or
    /// coding entry wants something small and non-zero (0.2 — a greedy decode
    /// loops), a chat entry the 0.7 default.
    var temperature: String = "0.7"
    /// `"true"` to send `chat_template_kwargs: {"enable_thinking": false}` with every request.
    ///
    /// A thinking-capable model (Qwen3 family, e.g. the local 27B) otherwise writes its reasoning
    /// into `content`, so a structured plan prompt spends the whole output budget on prose and
    /// returns no JSON (`finish_reason="length"`). Persisted as a string because the config store
    /// is string-valued; off by default so a provider that rejects the field (DeepSeek) is
    /// unaffected.
    var disableThinking: String = "false"
    /// `"true"` to omit `frequency_penalty`/`presence_penalty` from this profile's requests.
    ///
    /// Measured on the local 27B (2026-11-07): with the 0.3 penalties the model wrote three files
    /// of real code and then repeated one `class … : public Actor<…> {` line until the output limit,
    /// leaving unparseable JSON; with them omitted it returned the whole plan (`finish_reason`
    /// `stop`). Qwen3's guidance is to leave repetition penalties off. Turn this on for a local
    /// Qwen3; leave it off for DeepSeek, whose planning loop the penalties were added to cure.
    var disableRepetitionPenalties: String = "false"
    /// Tavily web-search API key (used by the `search/web` tools).
    ///
    /// Global, not a property of a profile: it rides along in this struct because
    /// the settings sheet edits it in the same form, and it saves through
    /// `config/set` rather than into a profile.
    var tavilyApiKey: String = ""

    /// The model choices available in the settings UI.
    ///
    /// `deepseek-chat` is the DEFAULT for planning/coding: verified live
    /// (2026-08-17) that the reasoning models (`deepseek-v4-pro`/`-flash`/`r1`)
    /// return EMPTY `content` + `finish_reason="length"` (all tokens in
    /// `reasoning_content`) for Spire's structured-JSON planning prompts,
    /// which the parser cannot use. `deepseek-chat` returns the JSON in
    /// `content`.
    ///
    /// The `qwen3.5-*` entries are the local Rapid-MLX server on the LAN
    /// (`docs/rapid-mlx-lan-server.md`). `qwen3.5-4b-4bit` is the alias the
    /// server answers to and `mlx-community/Qwen3.5-4B-MLX-4bit` is the
    /// weights it resolves to; both are listed because a persisted config may
    /// carry either spelling. Qwen3.5-4B was chosen over the larger candidates
    /// on measured throughput — see "Model selection" in that document.
    static let modelChoices = [
        "deepseek-chat",
        "deepseek-v4-pro",
        "deepseek-v4-flash",
        "deepseek-r1",
        "qwen3.5-4b-4bit",
        "mlx-community/Qwen3.5-4B-MLX-4bit",
        "qwen3.8-27b-4bit",
        "mlx-community/Qwen3.8-27B-4bit",
    ]

    enum CodingKeys: String, CodingKey {
        case apiUrl = "deepseek.api_url"
        case apiKey = "deepseek.api_key"
        case model = "deepseek.model"
        case maxTokens = "deepseek.max_tokens"
        case temperature = "deepseek.temperature"
        case disableThinking = "deepseek.disable_thinking"
        case disableRepetitionPenalties = "deepseek.disable_repetition_penalties"
        case tavilyApiKey = "tavily.api_key"
    }
}

extension LLMConfig {
    /// Build a profile from the core's serde field names, which is how
    /// `config/listProfiles` returns one (a profile *is* a Rust `LlmConfig`, so it
    /// carries the struct's field names, not the flat `deepseek.*` spellings the
    /// per-key writer speaks).
    init(core: [String: Any]) {
        self.init()
        if let value = core["provider"] as? String { provider = value }
        if let value = core["api_url"] as? String { apiUrl = value }
        if let value = core["api_key"] as? String { apiKey = value }
        if let value = core["model"] as? String { model = value }
        // The core holds the budget as a number and the temperature as a number;
        // the form edits both as strings, so they are rendered once here rather
        // than at every use site.
        if let value = core["max_tokens"] as? Int {
            maxTokens = String(value)
        }
        if let value = core["temperature"] as? Double {
            temperature = String(value)
        }
        if let value = core["disable_thinking"] as? Bool {
            disableThinking = value ? "true" : "false"
        }
        if let value = core["disable_repetition_penalties"] as? Bool {
            disableRepetitionPenalties = value ? "true" : "false"
        }
    }

    /// The payload `config/saveProfile` takes — the core's serde field names, in
    /// the types the core holds (the budget as a number, the switches as booleans);
    /// the form's strings are a display detail, not the wire format.
    ///
    /// The Tavily key is deliberately absent: a web-search key is global, not a
    /// property of the chosen model, so it saves through `config/set`.
    var corePayload: [String: Any] {
        [
            "provider": provider,
            "api_url": apiUrl,
            "api_key": apiKey,
            "model": model,
            "max_tokens": Int(maxTokens.trimmingCharacters(in: .whitespaces)) ?? 4096,
            "temperature": Double(temperature.trimmingCharacters(in: .whitespaces)) ?? 0.7,
            "disable_thinking": disableThinking == "true",
            "disable_repetition_penalties": disableRepetitionPenalties == "true",
        ]
    }
}
