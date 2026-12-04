// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// The bridge `AppleFoundationModelsBackend` runs: one JSON request on stdin, one JSON
// reply on stdout.
//
// `spire-core` is a Rust process and Foundation Models is a Swift framework, so the two
// meet at the smallest contract that survives an SDK change — a request object and a reply
// object — instead of an FFI boundary that would have to be re-declared per release.
//
//     → {"model":"…","prompt":"…","max_tokens":4096,"temperature":0.7}
//     ← {"text":"…"}
//     ← {"error":"…"}                      (also exits 1)
//
// `max_tokens` and `temperature` are the profile's, and both are applied: they become the
// session's `GenerationOptions`. That matters here rather than being a nicety — Foundation
// Models answers until it runs out of window, so a profile with no ceiling is a completion
// that can spend the whole context on one reply. `spire-core` always sends the profile's
// `max_tokens`; a request that omits it keeps the framework's default.
//
// No `usage` is reported. Foundation Models exposes no tokenizer, so a count here would be
// invented; callers compare characters instead (see `docs/small-model-fill-plan.md`), and
// the Rust side leaves the token fields at 0 when a reply omits them.
//
// Build with `./build.sh` (macOS 26 or later — the framework does not exist before it).

import Foundation

#if canImport(FoundationModels)
import FoundationModels
#endif

struct Request: Decodable {
    /// Decoded so a malformed request fails here rather than at the model; the profile's
    /// model name has no meaning to the system model, which is the only one on the device.
    let model: String?
    let prompt: String
    /// The profile's ceiling on the answer, in tokens. Applied as the session's
    /// `GenerationOptions.maximumResponseTokens`; absent, the framework's own default stands.
    let maxTokens: Int?
    /// The profile's sampling temperature, applied the same way. Absent, the default stands.
    let temperature: Double?

    enum CodingKeys: String, CodingKey {
        case model, prompt, temperature
        case maxTokens = "max_tokens"
    }
}

struct Reply: Encodable { let text: String }
struct Failure: Encodable { let error: String }

enum BridgeError: Error, CustomStringConvertible {
    case unavailable(String)
    case notAModel(String)

    var description: String {
        switch self {
        case .unavailable(let why): return "model unavailable: \(why)"
        case .notAModel(let prompt): return "empty prompt: \(prompt)"
        }
    }
}

func write(_ json: some Encodable) {
    let data = (try? JSONEncoder().encode(json)) ?? Data()
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data("\n".utf8))
}

func fail(_ message: String) -> Never {
    write(Failure(error: message))
    exit(1)
}

/// One turn of the on-device model.
///
/// The profile's `max_tokens` and `temperature` reach the framework through `GenerationOptions`;
/// nothing else in the request does. A negative or zero ceiling is dropped rather than passed on,
/// because the framework's window is the model's and a `0` there is a request for an empty answer.
func answer(_ prompt: String, maxTokens: Int?, temperature: Double?) async throws -> String {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        let model = SystemLanguageModel.default
        switch model.availability {
        case .available:
            let session = LanguageModelSession(model: model)
            let options = GenerationOptions(
                temperature: temperature,
                maximumResponseTokens: maxTokens.flatMap { $0 > 0 ? $0 : nil }
            )
            let response = try await session.respond(to: prompt, options: options)
            return response.content
        case .unavailable(let reason):
            throw BridgeError.unavailable("\(reason)")
        }
    }
    #endif
    throw BridgeError.unavailable("Foundation Models needs macOS 26 or later")
}

let input = FileHandle.standardInput.readDataToEndOfFile()
guard let request = try? JSONDecoder().decode(Request.self, from: input) else {
    fail("the request is not one JSON object carrying a `prompt`")
}
guard !request.prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
    fail(BridgeError.notAModel("nothing to answer").description)
}

// The framework is async and this is top-level code: enter the run loop once, leave it when
// the answer (or the failure) is in.
let finished = DispatchSemaphore(value: 0)
var outcome: Result<String, Error> = .failure(BridgeError.unavailable("no attempt was made"))

Task {
    do {
        outcome = .success(
            try await answer(
                request.prompt,
                maxTokens: request.maxTokens,
                temperature: request.temperature
            )
        )
    } catch {
        outcome = .failure(error)
    }
    finished.signal()
}
finished.wait()

switch outcome {
case .success(let text): write(Reply(text: text))
case .failure(let error): fail("\(error)")
}
