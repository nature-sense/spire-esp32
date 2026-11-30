import Foundation

/// Encodes and decodes messages between Swift and Rust.
/// Uses JSON for the wire format (the C FFI layer speaks JSON strings).
enum MessageSerializer {
    /// Encode a command name into a JSON request body.
    /// Produces: {"method": "chat/append", "params": {"chatId": "default", "content": command}}
    static func encode(command: String) throws -> Data {
        let body: [String: Any] = [
            "method": command,
            "params": [:]
        ]
        return try JSONSerialization.data(withJSONObject: body)
    }

    /// Encode a chat message into a JSON request body.
    ///
    /// `chat/append` only **stores** a message in the dialog — it never answers. It is used to keep
    /// the dialog the source of conversation history around the intent-routed completion.
    static func encode(chat text: String, role: String = "user") throws -> Data {
        let body: [String: Any] = [
            "method": "chat/append",
            "params": [
                "chatId": "default",
                "content": text,
                "options": ["role": role]
            ]
        ]
        return try JSONSerialization.data(withJSONObject: body)
    }

    /// Encode an LLM completion request — the **intent-routed** chat path.
    ///
    /// `llm/complete` is the only method that consults the `IntentRouterActor`: it matches the prompt
    /// against the seeded intents and, when the match is `board/capture`, appends the capture
    /// guidance to the system prompt and exposes `platform/validate`, `platform/write` and
    /// `platforms/reload` to the model. Sending `chat/append` instead would store the prompt and stop
    /// there, so the composer must use this to make a capture prompt actually do something.
    static func encode(complete prompt: String) throws -> Data {
        let body: [String: Any] = [
            "method": "llm/complete",
            "params": ["prompt": prompt]
        ]
        return try JSONSerialization.data(withJSONObject: body)
    }

    /// Decode a reply buffer into a Decodable type (JSON).
    static func decode<T: Decodable>(_ data: Data) throws -> T {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        return try decoder.decode(T.self, from: data)
    }

    /// Decode a chat response from JSON.
    static func decodeChat(_ data: Data) throws -> ChatMessage {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        // Try decoding as a full ChatMessage first
        if let decoded = try? decoder.decode(ChatMessage.self, from: data) {
            return decoded
        }
        // Fallback: the completion envelope. `llm/complete` answers `{"content": "..."}` on success
        // and `{"error": "..."}` when the LLM actor (or its tool loop) fails — surface both, rather
        // than reporting a decode failure for a message the core actually sent.
        if let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            if let content = json["content"] as? String {
                return ChatMessage(
                    id: UUID().uuidString,
                    role: .assistant,
                    content: content,
                    timestamp: Date()
                )
            }
            if let error = json["error"] as? String {
                return ChatMessage(
                    id: UUID().uuidString,
                    role: .system,
                    content: "⚠️ \(error)",
                    timestamp: Date()
                )
            }
        }
        throw MessageError.decodingFailed("Could not decode chat response")
    }

    /// Whether a `llm/complete` reply says the turn wrote a board or chip.
    ///
    /// Read from the raw envelope because `decodeChat` returns the message alone: the flag lives
    /// beside `content` (`{"content": …, "platforms_changed": true}`) and a core that predates it —
    /// or an `{"error": …}` reply — simply reads `false`, so nothing has to special-case it.
    static func platformsChanged(_ data: Data) -> Bool {
        guard let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return false
        }
        return json["platforms_changed"] as? Bool ?? false
    }

    /// Whether a `llm/complete` reply says the turn created a component.
    ///
    /// The sibling of `platformsChanged`, read from the same envelope
    /// (`{"content": …, "components_changed": true}`). A component is a library artifact, so the
    /// app re-reads component status rather than the platform catalogue; a core that predates the
    /// flag — or an `{"error": …}` reply — reads `false`.
    static func componentsChanged(_ data: Data) -> Bool {
        guard let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return false
        }
        return json["components_changed"] as? Bool ?? false
    }

    /// Whether a `llm/complete` reply says the turn **wrote a composition into a project**.
    ///
    /// The third sibling, read from the same envelope
    /// (`{"content": …, "composition_changed": true}`). A composition is a *tree's* artifact, so the
    /// surface that re-reads is the open project's design card rather than a catalogue or a library
    /// list — and a kept file (a tree that states something else) is deliberately not here, so the
    /// card does not re-read a design the turn did not change. A core that predates the flag — or an
    /// `{"error": …}` reply — reads `false`.
    static func compositionChanged(_ data: Data) -> Bool {
        guard let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return false
        }
        return json["composition_changed"] as? Bool ?? false
    }
}

enum MessageError: Error {
    case notImplemented
    case invalidMessage
    case encodingFailed
    case decodingFailed(String)
}