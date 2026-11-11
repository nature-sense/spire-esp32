import Foundation

/// Backend that communicates with the Rust core via JSON C FFI.
/// Locates libspire_esp32.dylib either inside the .app bundle
/// (Contents/Frameworks) or, during development, relative to the
/// project source tree.
final class SpireFFIBackend: UIBackend, @unchecked Sendable {

    private let loaded: Bool
    private let handle: UnsafeMutableRawPointer?

    /// True when libspire_esp32.dylib was loaded successfully (Rust core reachable).
    var isAvailable: Bool { loaded }

    init() {
        if let (h, path) = SpireFFIBackend.resolveHandle() {
            print("SpireFFI: loaded \(path)")
            self.handle = h
            self.loaded = true
        } else {
            print("SpireFFI: libspire_esp32.dylib not found (tried \(SpireFFIBackend.candidatePaths())) — running without Rust core")
            self.handle = nil
            self.loaded = false
        }
    }

    /// Where libspire_esp32.dylib is looked for, in order:
    ///
    /// 1) Bundled app:  Spire.app/Contents/Frameworks/libspire_esp32.dylib
    /// 2) Dev fallback: <repo-root>/target/release/libspire_esp32.dylib
    ///    (source file is at
    ///     .../spire-esp32/ui/swift/Sources/SpireUI/Bridge/SpireFFI.swift,
    ///     walk up 1:Bridge/ 2:SpireUI/ 3:Sources/ 4:swift/ 5:ui/ 6:spire-esp32/)
    static func candidatePaths() -> [String] {
        var candidates: [String] = []

        candidates.append(
            Bundle.main.bundleURL
                .appendingPathComponent("Contents")
                .appendingPathComponent("Frameworks")
                .appendingPathComponent("libspire_esp32.dylib")
                .path
        )

        candidates.append(
            URL(fileURLWithPath: #filePath)
                .deletingLastPathComponent()  // Bridge/
                .deletingLastPathComponent()  // SpireUI/
                .deletingLastPathComponent()  // Sources/
                .deletingLastPathComponent()  // swift/
                .deletingLastPathComponent()  // ui/
                .deletingLastPathComponent()  // spire-esp32/
                .appendingPathComponent("target")
                .appendingPathComponent("release")
                .appendingPathComponent("libspire_esp32.dylib")
                .path
        )

        return candidates
    }

    /// `dlopen` the core. `dlopen` is refcounted, so resolving more than once is
    /// intentional and cheap — `init` and the static `configDir()` both need it.
    static func resolveHandle() -> (handle: UnsafeMutableRawPointer, path: String)? {
        for path in candidatePaths() {
            if let h = dlopen(path, RTLD_NOW | RTLD_LOCAL) {
                return (h, path)
            }
        }
        return nil
    }

    /// The core's resolved per-application config directory
    /// (e.g. `~/.spire/spire-code`), or nil when the core is unavailable.
    ///
    /// Asked of the core rather than re-derived here, so the host and the core
    /// cannot disagree about the scope.
    static func configDir() -> String? {
        guard let (h, _) = resolveHandle() else { return nil }
        guard let dirSym = dlsym(h, "spire_config_dir") else { return nil }
        let freeSym = dlsym(h, "spire_free_string")
        let dirFn = unsafeBitCast(dirSym, to: (@convention(c) () -> UnsafeMutablePointer<CChar>?).self)
        let freeFn = unsafeBitCast(freeSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)
        guard let ptr = dirFn() else { return nil }
        defer { freeFn(ptr) }
        return String(cString: ptr)
    }

    /// The core's resolved **component library** root (the vendored `idf/`
    /// project), or nil when the core is unavailable.
    ///
    /// Asked of the core rather than re-derived here, so the icon bar's
    /// "Component Library" and the `spire-idf` corpus the core installs name the
    /// same tree.
    static func libraryRoot() -> String? {
        guard let (h, _) = resolveHandle() else { return nil }
        guard let dirSym = dlsym(h, "spire_library_root") else { return nil }
        let freeSym = dlsym(h, "spire_free_string")
        let dirFn = unsafeBitCast(dirSym, to: (@convention(c) () -> UnsafeMutablePointer<CChar>?).self)
        let freeFn = unsafeBitCast(freeSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)
        guard let ptr = dirFn() else { return nil }
        defer { freeFn(ptr) }
        return String(cString: ptr)
    }

    /// Block until the next pushed file-change event is available (or timeout).
    /// Returns the event JSON string, or nil on timeout.
    func waitForEvent(timeoutMs: UInt32) -> String? {
        guard loaded, let h = handle else { return nil }
        guard let waitSym = dlsym(h, "spire_wait_for_event") else { return nil }
        let freeSym = dlsym(h, "spire_free_string")
        let waitFn = unsafeBitCast(waitSym, to: (@convention(c) (UInt32) -> UnsafeMutablePointer<CChar>?).self)
        let freeFn = unsafeBitCast(freeSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)
        guard let ptr = waitFn(timeoutMs) else { return nil }
        defer { freeFn(ptr) }
        return String(cString: ptr)
    }

    func drainBuildEvents() -> String? {
        guard loaded, let h = handle else { return nil }
        guard let drainSym = dlsym(h, "spire_drain_build_events") else { return nil }
        let freeSym = dlsym(h, "spire_free_string")
        let drainFn = unsafeBitCast(drainSym, to: (@convention(c) () -> UnsafeMutablePointer<CChar>?).self)
        let freeFn = unsafeBitCast(freeSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)
        guard let ptr = drainFn() else { return nil }
        defer { freeFn(ptr) }
        return String(cString: ptr)
    }

    func waitForBuildEvent(timeoutMs: UInt32) -> String? {
        guard loaded, let h = handle else { return nil }
        guard let waitSym = dlsym(h, "spire_wait_for_build_event") else { return nil }
        let freeSym = dlsym(h, "spire_free_string")
        let waitFn = unsafeBitCast(waitSym, to: (@convention(c) (UInt32) -> UnsafeMutablePointer<CChar>?).self)
        let freeFn = unsafeBitCast(freeSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)
        guard let ptr = waitFn(timeoutMs) else { return nil }
        defer { freeFn(ptr) }
        return String(cString: ptr)
    }

    deinit {
        if let h = handle {
            dlclose(h)
        }
    }

    /// Send a JSON command and receive a JSON response.
    func send(_ data: Data) async throws -> Data {
        guard loaded, let h = handle else {
            throw MessageError.notImplemented
        }

        // Resolve function pointers
        guard let sendJsonSym = dlsym(h, "spire_send_json") else {
            throw MessageError.notImplemented
        }
        guard let freeStrSym = dlsym(h, "spire_free_string") else {
            throw MessageError.notImplemented
        }

        let sendJsonFn = unsafeBitCast(sendJsonSym, to: (@convention(c) (UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?).self)
        let freeStrFn = unsafeBitCast(freeStrSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)

        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let requestStr = String(data: data, encoding: .utf8) ?? ""
                let responsePtr = requestStr.withCString { cstr in
                    sendJsonFn(cstr)
                }

                guard let ptr = responsePtr else {
                    continuation.resume(throwing: MessageError.invalidMessage)
                    return
                }

                let responseStr = String(cString: ptr)
                freeStrFn(ptr)

                guard let responseData = responseStr.data(using: .utf8) else {
                    continuation.resume(throwing: MessageError.decodingFailed("UTF-8 decode failed"))
                    return
                }

                continuation.resume(returning: responseData)
            }
        }
    }
}

/// The command a host should run to attach a serial monitor to a board.
///
/// Asked of the core, not assembled here: the core already resolves ESP-IDF
/// (`idf_env::resolve_idf_install`) for `build_flash`, and the monitor must run in the
/// **same** environment that flashed the image — a second resolution in Swift could only
/// disagree with the one that put the firmware on the board.
///
/// The answer is always a command, and always one a PTY can start. SwiftTerm starts its child
/// with `execve`, which searches no `PATH` and writes nothing when it fails, so a `program` of
/// `idf.py` would be a window that opens empty — the core answers the venv's `python` (or the
/// script itself), and `/bin/zsh` only when nothing else can be named.
enum SpireIdfMonitor {
    struct Command {
        /// The executable to start in the PTY: an absolute interpreter or script, else `/bin/zsh`.
        let program: String
        /// Its arguments, ending in `monitor`.
        let args: [String]
        /// `KEY=VALUE` additions to the app's environment.
        let environment: [String]
        /// The application root — `idf.py monitor` reads `sdkconfig`/`build/` from here.
        let cwd: String
    }

    /// `nil` only when the core itself is unreachable, which is the one case where a
    /// terminal would have nothing meaningful to run.
    static func command(forProject project: String) -> Command? {
        guard let (h, _) = SpireFFIBackend.resolveHandle() else { return nil }
        guard let sym = dlsym(h, "spire_idf_monitor_command") else { return nil }
        guard let freeSym = dlsym(h, "spire_free_string") else { return nil }
        let commandFn = unsafeBitCast(
            sym, to: (@convention(c) (UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?).self)
        let freeFn = unsafeBitCast(
            freeSym, to: (@convention(c) (UnsafeMutablePointer<CChar>?) -> Void).self)
        guard let ptr = project.withCString({ commandFn($0) }) else { return nil }
        defer { freeFn(ptr) }

        guard let data = String(cString: ptr).data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let program = obj["program"] as? String, !program.isEmpty
        else { return nil }

        let args = obj["args"] as? [String] ?? []
        let pairs = obj["env"] as? [[String]] ?? []
        let environment = pairs.compactMap { pair -> String? in
            guard pair.count == 2 else { return nil }
            return "\(pair[0])=\(pair[1])"
        }
        let cwd = (obj["cwd"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? project
        return Command(program: program, args: args, environment: environment, cwd: cwd)
    }
}

/// Paths the host writes that belong to the core's scope.
///
/// The core owns `~/.spire/<app>/` (see `spire-core`'s `config`), so the host
/// places its own files beside the core's instead of re-deriving the scope.
/// Resolved once, from the core; falls back to the pre-scope `~/.spire` when the
/// core is unavailable, so the app still starts without the dylib.
enum SpireCorePaths {
    static let configDir: String = SpireFFIBackend.configDir()
        ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".spire").path

    /// The vendored component library (`idf/`), asked of the core so the icon bar
    /// and the `spire-idf` corpus name the same tree. Falls back to the in-repo
    /// location when the core is unavailable, so the icon still resolves during
    /// development without the dylib.
    static let libraryRoot: String = SpireFFIBackend.libraryRoot()
        ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("naturesense/spire/spire-esp32/idf").path
}