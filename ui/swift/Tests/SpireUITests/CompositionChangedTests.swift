import Testing
import Foundation
@testable import SpireUI

/// **What a chat turn tells the app about a project's design.**
///
/// `composition_changed` is the sibling of `platforms_changed` and `components_changed`, and the one
/// that makes a compose visible without reopening the pane: the bridge bumps `compositionTick`, the
/// design card reads the tree back, and the review with *Scaffold in detail* replaces the
/// conversation. These pin the read at the envelope — so the flag cannot be lost between the reply and
/// the tick — and the seed that starts the conversation with the board and the root already stated.
struct CompositionChangedTests {
    private func reply(_ json: String) -> Data { Data(json.utf8) }

    @Test("a turn that wrote a composition says so")
    func wroteAComposition() {
        let data = reply(#"{"content":"Composed it.","composition_changed":true}"#)
        #expect(MessageSerializer.compositionChanged(data))
    }

    @Test("a question, a kept file or a refusal reads as unchanged")
    func unchanged() {
        #expect(!MessageSerializer.compositionChanged(
            reply(#"{"content":"What should it do?","composition_changed":false}"#)
        ))
        #expect(!MessageSerializer.compositionChanged(reply(#"{"content":"Hello."}"#)))
        #expect(!MessageSerializer.compositionChanged(reply(#"{"error":"no model"}"#)))
        #expect(!MessageSerializer.compositionChanged(Data("not json".utf8)))
    }

    /// The three flags live beside one another, so reading one must not disturb the others — and the
    /// reply must still decode to the assistant's message.
    @Test("the flags are read independently and the reply still decodes")
    func siblingFlags() throws {
        let data = reply(
            #"{"content":"Composed it.","composition_changed":true,"platforms_changed":false,"components_changed":false}"#
        )
        #expect(MessageSerializer.compositionChanged(data))
        #expect(!MessageSerializer.platformsChanged(data))
        #expect(!MessageSerializer.componentsChanged(data))
        let message = try MessageSerializer.decodeChat(data)
        #expect(message.role == .assistant)
        #expect(message.content == "Composed it.")
    }

    /// **The seed the board-first flow starts from.** It has to carry the phrase the router matches and
    /// the board's exact facts — a compose is resolved against them — plus the root the file belongs
    /// in, and the person's own words, without asking for either answer again.
    @Test("the compose seed states the intent, the board and the root")
    func composeSeed() throws {
        let board = try self.board(
            id: "m5stack-core-s3",
            name: "M5Stack Core S3",
            chip: "esp32s3",
            bsp: "espressif/m5stack_core_s3"
        )
        let prompt = SpireBridge.applicationComposePrompt(
            description: "  A PM2.5 meter on a small screen.  ",
            board: board,
            chip: "esp32s3",
            root: "/tmp/meter",
            libraryRoot: "/tmp/library"
        )

        #expect(prompt.contains("create an application"), "the phrase the intent router matches")
        #expect(prompt.contains("A PM2.5 meter on a small screen."), "the person's own words travel")
        #expect(!prompt.contains("  A PM2.5"), "the description is trimmed")
        #expect(prompt.contains("\"board\": \"m5stack-core-s3\""))
        #expect(prompt.contains("\"chip\": \"esp32s3\""))
        #expect(prompt.contains("\"bsp\": \"espressif/m5stack_core_s3\""))
        #expect(prompt.contains("/tmp/meter"), "the tree the composition is written into")
        #expect(prompt.contains("\"meter\""), "the name is the tree's own folder")
        #expect(prompt.contains("/tmp/library"),
                "the library its existing/stub claims are checked against")
        #expect(prompt.contains("rootDir"), "the door's parameter, so the file lands in the tree")
        #expect(prompt.contains("Do not ask"), "both answers are stated, so neither is asked twice")
        #expect(prompt.contains("do not stop for confirmation"),
                "the compose is one turn, not a pause after a brief")
        #expect(prompt.contains("needs no separate call"),
                "the door reads the brief from the description itself")
    }

    @Test("a board with no BSP sends none")
    func seedWithoutBsp() throws {
        let board = try self.board(id: "esp32-devkit", name: "ESP32 DevKit", chip: "esp32", bsp: nil)
        let prompt = SpireBridge.applicationComposePrompt(
            description: "Blink the LED.",
            board: board,
            chip: "esp32",
            root: "/tmp/blink",
            libraryRoot: nil
        )
        #expect(!prompt.contains("\"bsp\""),
                "no BSP is Spire's own backend, not an empty dependency")
        #expect(!prompt.contains("libraryRoot"), "no library named, so none is sent")
    }

    /// A `Platform` as `platforms/list` sends one — the fields the seed reads (`id`, `name`, `chip`,
    /// `bsp`), decoded through the same serializer the bridge uses rather than built by hand.
    private func board(
        id: String,
        name: String,
        chip: String,
        bsp: String?
    ) throws -> Platform {
        var fields: [String] = [
            "\"id\": \"\(id)\"",
            "\"name\": \"\(name)\"",
            "\"os\": \"esp-idf\"",
            "\"architecture\": {\"cpu_family\": \"xtensa\", \"cpu\": \"\(chip)\","
                + " \"endian\": \"little\", \"target_triple\": \"t\"}",
            "\"toolchain\": {\"c\": \"c\", \"cpp\": \"cpp\", \"ar\": \"ar\", \"strip\": \"strip\","
                + " \"c_args_extra\": [], \"cpp_args_extra\": [], \"linker_args_extra\": [],"
                + " \"needs_exe_wrapper\": false}",
            "\"sysroot\": {\"root\": \"\", \"lib_dirs\": [], \"include_dirs\": [],"
                + " \"pkg_config_libdir\": []}",
            "\"embedded\": true",
            "\"kind\": \"board\"",
            "\"chip\": \"\(chip)\"",
        ]
        if let bsp { fields.append("\"bsp\": \"\(bsp)\"") }
        let json = "{" + fields.joined(separator: ",") + "}"
        return try MessageSerializer.decode(Data(json.utf8))
    }
}
