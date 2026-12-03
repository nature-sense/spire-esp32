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
    /// Accepted and currently unused: this bridge runs the model at the framework's own
    /// defaults. Wire them into `answer` (`GenerationOptions(temperature:)`) if a profile
    /// ever needs a temperature — the field is already on the wire.
    let maxTokens: Int?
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
func answer(_ prompt: String) async throws -> String {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        let model = SystemLanguageModel.default
        switch model.availability {
        case .available:
            let session = LanguageModelSession(model: model)
            let response = try await session.respond(to: prompt)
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
        outcome = .success(try await answer(request.prompt))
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
