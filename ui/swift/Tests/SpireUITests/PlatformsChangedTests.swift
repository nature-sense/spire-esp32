import Testing
import Foundation
@testable import SpireUI

/// **What a chat turn tells the app about the catalogue.**
///
/// `platforms_changed` is the one field that makes a capture's success visible without a reload:
/// the bridge bumps `platformsTick`, and the Boards/Chips screens re-read on it. These pin the
/// read, so the flag cannot be lost between the reply envelope and the tick that refreshes the
/// list — the failure that left a captured board out of the catalogue until the next screen visit.
struct PlatformsChangedTests {
    private func reply(_ json: String) -> Data { Data(json.utf8) }

    @Test("a turn that wrote a board says so")
    func wroteAPlatform() {
        let data = reply(#"{"content":"Captured the board.","platforms_changed":true}"#)
        #expect(MessageSerializer.platformsChanged(data))
    }

    @Test("a plain answer does not move the catalogue")
    func plainAnswer() {
        let data = reply(#"{"content":"Hello.","platforms_changed":false}"#)
        #expect(!MessageSerializer.platformsChanged(data))
    }

    @Test("a reply without the field — or an error — reads as unchanged")
    func missingFieldOrError() {
        #expect(!MessageSerializer.platformsChanged(reply(#"{"content":"Hello."}"#)))
        #expect(!MessageSerializer.platformsChanged(reply(#"{"error":"no model"}"#)))
        #expect(!MessageSerializer.platformsChanged(Data("not json".utf8)))
    }

    /// The extra field must not cost the reply its message: `decodeChat` has to keep returning the
    /// assistant's text now that the envelope carries a sibling flag.
    @Test("the reply still decodes to the assistant's message")
    func theReplyStillDecodes() throws {
        let data = reply(#"{"content":"Captured the board.","platforms_changed":true}"#)
        let message = try MessageSerializer.decodeChat(data)
        #expect(message.role == .assistant)
        #expect(message.content == "Captured the board.")
    }
}
