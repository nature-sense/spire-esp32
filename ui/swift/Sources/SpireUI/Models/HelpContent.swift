import Foundation

/// One help document: what its window is titled and the markdown it shows.
///
/// A topic is a value rather than a `View`, so the prose can live beside the model it explains
/// while the window that shows it stays one small portal (`HelpPortal`).
struct HelpTopic {
    let title: String
    let markdown: String
}

/// The help documents behind the Boards and Chips screens' "?" buttons.
///
/// The prose lives here, in one place, rather than in the views: a card names a topic
/// (`HelpContent.build`) and the window renders it, so a document can be corrected without touching
/// layout. Each document explains what the screen shows and what it means; the files and links
/// behind it stay out of the text.
enum HelpContent {

    // MARK: - Screen overview

    static let boardsOverview = HelpTopic(title: "Boards", markdown: """
        # Boards

        A board is the physical thing firmware is built for — the board that runs it. This screen lists every board in the project and shows everything known about the selected one.

        ## What the cards answer

        - **Identity** — the name and ID, and the chip on the board.
        - **Implements** — the things the board can do: a display, a camera, audio.
        - **Pins** — which physical pin does what.
        - **Companion** — any extra chips the board has besides its main one.
        - **Build** — how code for it is compiled: processor, toolchain, sysroot.
        - **BSP** — the board-support package that brings up its hardware.
        - **Device** — how to reach the board, and where a built program is installed.
        - **Library hints** — notes about its software and drivers.

        An entry that declares nothing at all shows a single **Capabilities** card saying so.

        The cards show the latest known facts; Reload re-reads them.

        **Add board…** captures a new board into the catalogue: the assistant asks which board, then researches it and writes the entry.
        """)

    static let chipsOverview = HelpTopic(title: "Chips", markdown: """
        # Chips

        A chip is the processor a board is built around — the ESP32-S3, for example. This screen lists every chip in the project and shows everything known about the selected one. A board answers "what can be built for"; a chip answers "what silicon is available".

        ## What the cards answer

        - **Identity** — the name and ID, and the chip family it belongs to.
        - **Provides** — the things this chip can do: Wi-Fi, Bluetooth.
        - **Pins** and **Companion** — wiring and companion chips, if any are declared on it.
        - **Build** — how code for it is compiled.
        - **Library hints** — notes about its software and drivers.

        An entry that declares nothing at all shows a single **Capabilities** card saying so.

        A board's Build card is filled in from its chip, which is why that card names the chip at the top.

        **Add chip…** captures a new chip into the catalogue: the assistant asks which chip, then researches the silicon and writes it — the chip entry only, with no board facts.
        """)

    static let componentsOverview = HelpTopic(title: "Components", markdown: """
        # Components

        A component is one part of the **component library** — a driver for one device, or a piece of pure code. The Component Library screen is read-only: it lists the library's components and shows how settled each contract is.

        ## The two kinds

        - **Driver** — one device on one bus. Its skeleton has a bus seam, a fake bus and a host-test harness; the protocol is written from the device's datasheet.
        - **Library** — pure code: an algorithm, a filter, a codec. It has a plain unit test, and no device, no bus and no board.

        The kind is stated when the component is created and decides the whole skeleton. It is not changed later.

        ## Creating one

        **Create with chat…** — on a library project's surface, and in the assistant's header — creates a component from a conversation: the assistant asks what it should be, decides the kind, researches the part (its own facts first, then the datasheet), then writes the skeleton and stores its spec. **Add** opens the same thing as a form, for when the kind, name and bus are already known.

        A new component is a **skeleton**, not a finished driver. Its code is filled in by an edit, and the component's host test is the gate: a change is kept only if the test still passes, and rolled back byte-for-byte otherwise.
        """)

    static let identity = HelpTopic(title: "Identity", markdown: """
        # Identity

        The name and ID this entry is known by.

        - **Id** — a short, stable identifier (`esp32s3`, `m5stack-core-s3`). Everything else refers to it by this name, so it is the one name that should not change casually.
        - **OS** — what it builds for. For these boards that is `esp-idf`, which is also how a bare-metal board is told apart from a desktop or Linux target.
        - **Family** — the family this chip belongs to (`esp32`), when it has one. One family can hold several chips that still compile differently.
        - **Chip** — the chip on this board. A board does not repeat its chip's build details; its Build card gets them from here.

        A chip lists an ID, an OS and (usually) a family, but no chip of its own — it *is* the chip.
        """)

    // MARK: - Per-card help

    static let realizes = HelpTopic(title: "Implements", markdown: """
        # Implements

        The things this board can do, each with the details written under it.

        A **capability** is simply "something the board can do" — a display, a camera, audio, a battery, a clock. Each is named (for example `media.display`) and followed by its specifics, like `interface: spi`.

        - A capability with no specifics is still listed — an empty `sensing.imu` means "this board has an IMU", and that is already a fact.
        - Lists are shown on one line, and nested details are shown as `{ … }`.
        - Two details have special meaning: `via` says which chip makes it possible (usually the board's own chip), and `firmware` says what has to be running on that chip for it to work.

        The chip's side of the same idea is **Provides**.
        """)

    static let provides = HelpTopic(title: "Provides", markdown: """
        # Provides

        The things this chip can do, each with the details written under it.

        A **capability** is "something the chip can do" — Wi-Fi, Bluetooth, an NPU, video encoding. Each is named (for example `radio.wifi`) and followed by its specifics, like `standard: 802.11bgn` and `bands: [2.4g]`.

        - If a capability is not listed, the chip does not have it — there is no "no NPU" field to fill in. A detail left out is likewise a fact about the silicon, not a missing value.
        - The names are checked against a known list, so a misspelling cannot slip through as if it were a real capability.

        A board does not repeat this list; it lives on the chip's own screen.
        """)

    static let pins = HelpTopic(title: "Pins", markdown: """
        # Pins

        What each pin on the board is wired to.

        Each row names a function and its assignment — for example `i2c_internal` is SDA on GPIO12 and SCL on GPIO11, and `display` is MOSI/SCK/CS/DC on GPIO37/36/3/35.

        - A function can be grouped, like `grove.a` and `grove.b` for two ports of one connector.
        - A bare list (`strapping: [GPIO2, GPIO8, GPIO9]`) just names the pins, with no extra detail.
        - Pins belong to the *board*, not the chip: the same chip on two boards can be wired completely differently.
        """)

    static let boardPicture = HelpTopic(title: "Board picture", markdown: """
        # Board picture

        A photograph or drawing of **this board**, when the catalogue ships one. The board YAML
        names it with `image:` — a filename beside the YAML, or an `http(s)` URL. A filename is
        resolved by the core against the catalogue directory, so the picture travels with the board
        definition rather than being baked into the app.

        A board with no picture yet shows an **Add Picture…** control instead of an image: choose an
        image file from anywhere on disk, and the core files it beside the board YAML under the
        board's own name — `<board-id>.png`, converted from whatever was picked — so the picture
        appears at once, on the same screen. Naming it for the board is what keeps two boards from
        sharing one file, and the `.png` is what the stored file actually is. A board that already
        has a picture offers **Replace Picture…**, which makes the same choice and puts the new
        picture where the old one was. Only boards have pictures — a chip is silicon, not a thing
        you photograph. The board's `pins:` card below still describes its wiring either way.
        """)

    static let carries = HelpTopic(title: "Companion", markdown: """
        # Companion

        Extra chips a board has besides its main processor — for example the ESP32-C6 radio chip on the Stamp-P4.

        Each row is the extra chip and what it is for:

        - **role** — what it does (`radio`).
        - **link** — how it is connected to the main chip (for example `{ bus: uart }`).
        - **firmware** — what has to run on it (`esp-hosted`).

        These are *chips*, not parts. A display or a sensor is recorded separately as a device, not here.
        """)

    static let capabilities = HelpTopic(title: "Capabilities", markdown: """
        # Capabilities

        A board or chip's capabilities are what it can do and how it is wired up. This entry declares none of them.

        - **Implements** — what a board can do.
        - **Provides** — what a chip can do.
        - **Pins** — the wiring.
        - **Companion** — extra chips on a board.

        Either the entry has not been added to the project yet (restarting the app adds it) or it genuinely has nothing to declare. An empty list is a fact, not a missing field.
        """)

    static let build = HelpTopic(title: "Build", markdown: """
        # Build

        How code for this entry is compiled: the processor, the C toolchain, and the sysroot.

        A board does not state these itself — it borrows them from its chip, which is why a board's Build card opens with a `Chip` line. The same facts appear on the chip's own screen.

        ## Architecture

        - **CPU family** — the instruction set (`xtensa`, `riscv`).
        - **CPU** — the part (`esp32s3`, `esp32c6`).
        - **Endian** — `little` or `big`: the byte order the compiler assumes.
        - **Triple** — the target name the toolchain is built for (`xtensa-esp32s3-elf`). Two chips in one family can have different triples.
        - **March** — extra `-march` flags when the target needs them (`rv32imac`).

        ## Toolchain

        - **C**, **C++**, **ar**, **strip** — the programs the build runs.
        - **Linker** — the linker, when it is not the C compiler's default.
        - **pkgconfig** — `pkg-config`, when the sysroot ships one.
        - **C args**, **C++ args**, **Linker args** — extra flags added to every build.

        ## Sysroot

        - **Root** — the sysroot folder, the base everything else is relative to.
        - **Lib dirs**, **Include dirs** — where the linker and compiler look for files.
        - **pkg-config libdir** — where `pkg-config` searches.

        ESP-IDF provides its own compilers, so unless an entry says otherwise the toolchain shown is the default `clang`/`llvm-*` set and the sysroot is empty. An entry that does state a sysroot is checked against it: an empty one is refused for a cross-build.
        """)

    static let bsp = HelpTopic(title: "BSP", markdown: """
        # BSP

        The board's board-support package — the software that brings up its display, touch, power and I/O. For ESP-IDF boards it is a managed component such as `espressif/m5stack_core_s3`, added to a project with `idf.py add-dependency espressif/m5stack_core_s3`.

        A BSP belongs to one board, not to a whole chip family: two boards on the same chip have different displays and wiring, so each brings up its own hardware.

        If a board has no BSP, Spire generates the bring-up code itself. Showing the name at all keeps "Spire generates it" distinct from "a vendor wrote it".
        """)

    static let device = HelpTopic(title: "Device", markdown: """
        # Device

        How to reach this board, and where a built program is installed on it.

        - **MCP URL** — the board's management endpoint (its `spire-target-mcp` server), contacted over HTTP.
        - **Deploy to** — where installed programs go on the board.

        If the board needs a login token, it is not shown here.

        A board with no entry here cannot be reached, which is why "Run tests on board" and "Deploy binary" stay unavailable for it. A board can also be reachable but have no deploy location — it can be talked to, but not installed onto.
        """)

    static let libraryHints = HelpTopic(title: "Library hints", markdown: """
        # Library hints

        Free-form notes about this entry's software and hardware — how to reach the LED, which API is deprecated, what the BSP already sets up.

        They serve two readers: the person choosing a board, and the code generator.

        - Shown while a board is being chosen, because "how to reach the LED on this chip" is exactly what makes a board choice informed.
        - Fed into code generation, so the generated program uses the board's real peripherals and libraries instead of guessing.
        - Left free-form on purpose — they are guidance, not a form to fill in.

        The text is plain markdown (bold, bullets, code) and can be selected and copied. A board with no hints simply has none — there is nothing missing.
        """)
}
