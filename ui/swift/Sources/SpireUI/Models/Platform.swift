import Foundation

/// A cross-compilation platform definition (mirror of `spire_modules::Platform`).
struct Platform: Identifiable, Codable, Hashable {
    let id: String
    let name: String
    let os: String
    let architecture: PlatformArchitecture
    let toolchain: PlatformToolchain
    let sysroot: PlatformSysroot
    /// Board **family** this variant belongs to (`esp32`, `rp2040`).
    ///
    /// Grouping only: one backend crate serves a whole family, while the unit of compilation stays
    /// the variant (the triple differs between chips).
    let family: String?
    /// Notes about this platform's SDKs, drivers and constraints, one record per statement and each
    /// carrying the origin the core recorded for it.
    ///
    /// Shown while a board is chosen — "how to reach the LED on this chip" is exactly what makes a
    /// board choice informed — and injected into the implementation fill prompt so a generated
    /// implementation uses that board's peripherals.
    let libraryHints: LibraryHints?
    /// True for a board a firmware project targets; false for a host or a Linux cross-target.
    ///
    /// **Sent by `platforms/list`, not derived here.** The rule is `os`, which is what the build
    /// itself keys on, and a second copy of it in Swift could only ever disagree with the first —
    /// the wizard filters its platform list on this flag.
    let embedded: Bool
    /// `"board"` or `"chip"` — which kind of thing this entry names.
    ///
    /// **Sent by `platforms/list`, not derived here**, for the same reason `embedded` is. Board and
    /// chip are not interchangeable — a Linux SBC entry names the board it is built for, a bare-metal
    /// entry names the processor — so the platforms screen sections by this instead of showing one
    /// undifferentiated list. Optional only so a payload from an older core still decodes.
    let kind: String?
    /// The chip this board carries (`chip:` in the registry YAML).
    ///
    /// A board declares its silicon and states none of the build facts — the triple, the
    /// toolchain, the sysroot are the chip's — so this is the link the detail panel follows to
    /// show what a board is built with, rather than three empty groups. Absent on a chip (it *is*
    /// the chip) and on a Linux SBC that states its own config.
    let chip: String?
    /// The board's BSP, as its SDK names it (`bsp:` in the board YAML) — under ESP-IDF a managed
    /// component, e.g. `m5stack_core_s3`.
    ///
    /// Board-scoped: one chip serves several boards, while the BSP brings up *this* board's
    /// display, touch and power. Absent means Spire generates its own backend, so a board pointing
    /// at a vendor BSP stays distinguishable from one that has none.
    let bsp: String?
    /// A picture of **this board** (`image:` in the board YAML), already resolved by the core to an
    /// absolute path beside the catalogue — or an `http(s)` URL the YAML named.
    ///
    /// Board-scoped: what a board looks like is not a fact about its silicon. Absent means the
    /// catalogue has no picture, so no picture card is shown.
    let image: String?
    /// The board this platform can reach, when it declares `device:`. Absent for
    /// the host and for platforms with no board — which is what tells the UI
    /// whether "Run tests on board" / "Deploy binary" can apply.
    let device: PlatformDevice?
    /// The capability blocks the graph holds for this entry — `realizes` / `provides` / `carries` /
    /// `pins`, each with its values.
    ///
    /// **Sent by `platforms/config` only**: `platforms/list` omits it (the wizard needs the build
    /// facts, not the wiring), so it is optional and nil there.
    let capabilityBlocks: CapabilityBlocks?

    enum CodingKeys: String, CodingKey {
        case id, name, os, architecture, toolchain, sysroot, family, embedded, device, kind, chip
        case bsp, image
        case libraryHints = "library_hints"
        case capabilityBlocks = "capability_blocks"
    }
}

/// One `library_hints:` statement, with the origin the core recorded for it.
///
/// The prose is what the implementation prompt reads **as authoritative**, so the core keeps where
/// it came from on the same record (`LibraryHint` in the Rust model). A hint with a `source` and
/// `confirmed == false` is one the capture saw but could not confirm — the screen says so rather
/// than showing it as a plain fact.
struct LibraryHint: Codable, Hashable {
    /// The prose itself.
    let text: String
    /// Where it came from — a URL, a datasheet page, a schematic reference.
    let source: String?
    /// Whether that origin is confirmed.
    let confirmed: Bool
}

/// `library_hints:` as the core sends it: records now, one prose block from an older core.
///
/// A block scalar is read as its non-empty lines with no origin claimed — the same rule the core's
/// own reader applies (`LibraryHint::from_value`), so a payload from either side renders the same
/// hints instead of failing to decode the whole platform.
struct LibraryHints: Codable, Hashable {
    let hints: [LibraryHint]

    /// Encoded as the records it holds — the spelling the core writes, never the prose block.
    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(hints)
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let records = try? container.decode([LibraryHint].self) {
            hints = records
            return
        }
        let prose = try container.decode(String.self)
        hints = prose
            .split(separator: "\n", omittingEmptySubsequences: true)
            .map {
                LibraryHint(
                    text: $0.trimmingCharacters(in: .whitespaces),
                    source: nil,
                    confirmed: false
                )
            }
            .filter { !$0.text.isEmpty }
    }
}

/// Which kind of entry a [`Platform`] names — the axis Foundation's two platform screens split on.
///
/// The rule is the core's own (`Platform::kind`, the value `platforms/config` sends as `kind`): **a
/// board declares the silicon it carries, a chip is what is left**. It is read off `chip` rather
/// than the decoded string so the screen and the core cannot disagree — and so an entry is still
/// classified when a payload omits `kind`.
enum PlatformKind: String {
    case board
    case chip
}

extension Platform {
    /// The kind this entry is, resolved to the core's rule rather than the sent `kind` string.
    var resolvedKind: PlatformKind { chip != nil ? .board : .chip }
}

/// A platform's board (`device:` in `~/.spire/platforms/<id>.yaml`).
struct PlatformDevice: Codable, Hashable {
    let mcp: PlatformDeviceMcp?
    let deploy: PlatformDeploy?

    /// True when this platform declares a reachable MCP endpoint.
    var hasMcp: Bool {
        !(mcp?.url.trimmingCharacters(in: .whitespaces) ?? "").isEmpty
    }
}

/// The board's MCP endpoint — a `spire-target-mcp` server over Streamable HTTP.
struct PlatformDeviceMcp: Codable, Hashable {
    let url: String
    /// Optional bearer token; the field is never displayed.
    let token: String?
}

/// Where deployed binaries are installed on the board (`device.deploy`).
struct PlatformDeploy: Codable, Hashable {
    let dest: String
}

struct PlatformArchitecture: Codable, Hashable {
    let cpuFamily: String
    let cpu: String
    let endian: String
    let targetTriple: String
    let march: String?

    enum CodingKeys: String, CodingKey {
        case cpuFamily = "cpu_family"
        case cpu
        case endian
        case targetTriple = "target_triple"
        case march
    }
}

struct PlatformToolchain: Codable, Hashable {
    let c: String
    let cpp: String
    let ar: String
    let strip: String
    let ld: String?
    let pkgconfig: String?
    let cArgsExtra: [String]
    let cppArgsExtra: [String]
    let linkerArgsExtra: [String]
    let needsExeWrapper: Bool

    enum CodingKeys: String, CodingKey {
        case c, cpp, ar, strip, ld, pkgconfig
        case cArgsExtra = "c_args_extra"
        case cppArgsExtra = "cpp_args_extra"
        case linkerArgsExtra = "linker_args_extra"
        case needsExeWrapper = "needs_exe_wrapper"
    }
}

struct PlatformSysroot: Codable, Hashable {
    let root: String
    let libDirs: [String]
    let includeDirs: [String]
    let pkgConfigLibdir: [String]

    enum CodingKeys: String, CodingKey {
        case root
        case libDirs = "lib_dirs"
        case includeDirs = "include_dirs"
        case pkgConfigLibdir = "pkg_config_libdir"
    }
}