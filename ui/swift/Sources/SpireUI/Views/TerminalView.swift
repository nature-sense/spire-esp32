import SwiftUI
import AppKit
import SwiftTerm

/// What a terminal window runs.
///
/// Two launches, one PTY. `.loginShell` is the rail's Terminal; `.command` is a feature's own
/// process — the Monitor runs `idf.py monitor` here rather than growing a second, hand-rolled
/// console. SwiftTerm already decodes the stateful byte stream a serial console emits (`\r`,
/// `ESC[K` erase, cursor moves, colours) and Ctrl+] reaches the process as a keystroke, which is
/// exactly what `idf.py monitor` expects.
enum TerminalLaunch {
    /// The rail's Terminal: a login shell in the project (or home).
    case loginShell(cwd: String?)
    /// A process a feature owns, with the environment additions it needs.
    case command(program: String, args: [String], environment: [String], cwd: String)
}

/// An embedded, fully interactive terminal backed by SwiftTerm's real
/// VT100/xterm emulator. It correctly decodes the stateful 2-D byte stream
/// interactive shells emit (`\r`, `ESC[K`/`ESC[J` erase, cursor moves,
/// bracketed paste) — the way my earlier hand-rolled text renderer could not.
struct TerminalView: NSViewRepresentable {
    let launch: TerminalLaunch

    /// The rail's Terminal: a login shell in `cwd` (the open project's root).
    init(cwd: String?) {
        self.launch = .loginShell(cwd: cwd)
    }

    /// A feature's own process — the Monitor's `idf.py monitor`.
    init(program: String, args: [String], environment: [String] = [], cwd: String) {
        self.launch = .command(program: program, args: args, environment: environment, cwd: cwd)
    }

    func makeNSView(context: Context) -> LocalProcessTerminalView {
        let term = OwnedTerminalView(frame: .zero)
        switch launch {
        case .loginShell(let cwd):
            let shell = ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh"
            // SwiftTerm starts the process with the host cwd; start zsh with an
            // explicit `cd` so the shell lands in the project directory.
            let cmd: String
            if let dir = cwd, !dir.isEmpty {
                let escaped = dir.replacingOccurrences(of: "'", with: "'\\''")
                cmd = "cd '\(escaped)' 2>/dev/null || true; exec \(shell) -l"
            } else {
                cmd = "exec \(shell) -l"
            }
            term.startProcess(executable: "/bin/zsh", args: ["-c", cmd])
        case .command(let program, let args, let environment, let cwd):
            // SwiftTerm's `environment` **replaces** the child's whole environment, so the base is
            // this app's own and the additions are laid over it: a PTY without `HOME` is a monitor
            // that cannot read `~/.espressif`, and one without `PATH` cannot find `git`.
            let base = Self.inheritedEnvironment()
            term.startProcess(
                executable: program,
                args: args,
                environment: Self.merge(base: base, overrides: environment),
                currentDirectory: cwd
            )
        }
        return term
    }

    func updateNSView(_ nsView: LocalProcessTerminalView, context: Context) {
        // Static configuration — nothing to update.
    }

    /// The environment a **command** starts from: this app's own, which is what a child of a
    /// terminal inherits, with the terminal variables asserted.
    ///
    /// `Terminal.getEnvironmentVariables` is *not* this. It is SwiftTerm's default for the shell it
    /// starts itself, and it deliberately leaves out `PATH` (`/* "PATH" */`) along with everything
    /// else outside a fixed handful of names. A login shell survives that — it rebuilds `PATH` from
    /// its profiles — but the Monitor's `idf.py` has no profile to rebuild it from, and a process
    /// with no `PATH` cannot find `git`, `cmake` or the toolchain however absolute its own
    /// executable is.
    ///
    /// `TERM`/`COLORTERM` are *asserted* rather than inherited: the emulator on the other end of
    /// the PTY is an xterm-256color whatever this app was launched with (`TERM=dumb` under a
    /// debugger, a `screen` name under tmux). `LANG` is only filled in when absent, because the
    /// person's locale is theirs.
    static func inheritedEnvironment() -> [String] {
        var byKey = ProcessInfo.processInfo.environment
        byKey["TERM"] = "xterm-256color"
        byKey["COLORTERM"] = "truecolor"
        if byKey["LANG"] == nil {
            byKey["LANG"] = "en_US.UTF-8"
        }
        return byKey.map { "\($0.key)=\($0.value)" }
    }

    /// `KEY=VALUE` entries from `overrides`, laid over the same-key entries of `base`. Last wins,
    /// which is what an environment is.
    static func merge(base: [String], overrides: [String]) -> [String] {
        var byKey: [String: String] = [:]
        for entry in base + overrides {
            guard let split = entry.firstIndex(of: "=") else { continue }
            byKey[String(entry[..<split])] = String(entry[entry.index(after: split)...])
        }
        return byKey.map { "\($0.key)=\($0.value)" }
    }
}

/// A SwiftTerm view that **owns the lifetime of its child**: when its window closes, the child is
/// terminated.
///
/// `TerminalPortal.present` keeps a closed window alive (`isReleasedWhenClosed = false`, so the
/// view is not deallocated under its own delegate), which also keeps the PTY master open — and so
/// keeps the child running. SwiftTerm does not kill the child on deallocation, so closing the
/// window used to leave an `idf.py monitor` behind, holding the board's serial port: the next
/// Monitor, or a flash, then failed with `Resource temporarily unavailable`. Killing the child when
/// its window closes is what a terminal emulator does, and `idf.py monitor` exits on it exactly as
/// it does on Ctrl+D.
///
/// The tree follows the terminal, not just the direct child: `terminate()` closes the PTY master,
/// so anything the child spawned around that terminal sees EOF and exits (which is how
/// `idf_monitor` and its `esp_idf_monitor` child leave), and it signals the process it started.
private final class OwnedTerminalView: LocalProcessTerminalView {
    /// Set once the window has been observed: `viewDidMoveToWindow` also fires when the view
    /// *leaves* its window, and the guard keeps that from registering a second observer.
    private var windowObserver: NSObjectProtocol?

    /// Close and `deinit` can both ask for the kill; once is enough.
    private var hasTerminated = false

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard windowObserver == nil, let window else { return }
        windowObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: window, queue: .main
        ) { [weak self] _ in
            self?.terminateOnce()
        }
    }

    /// Backstop for a view torn down without its window closing (app quit, view replaced).
    deinit {
        terminateOnce()
    }

    private func terminateOnce() {
        guard !hasTerminated else { return }
        hasTerminated = true
        let pid = process?.shellPid ?? 0
        terminate()
        reap(pid)
    }

    /// SwiftTerm's `terminate()` signals the child but nothing reaps it — it cancels its own exit
    /// monitor first — so without this a closed window leaves a `<defunct>` entry behind for the
    /// life of the app, one per Monitor/terminal opened. We are the parent, so the `waitpid` is
    /// ours to do; polling in the background keeps the main thread out of it.
    private func reap(_ pid: pid_t) {
        guard pid > 0 else { return }
        DispatchQueue.global(qos: .utility).async {
            for _ in 0..<40 {
                var status: Int32 = 0
                let reaped = waitpid(pid, &status, WNOHANG)
                // `ECHILD` is someone else (SwiftTerm) having got there first, which is just as
                // good a result as our own.
                if reaped == pid || (reaped == -1 && errno == ECHILD) { return }
                usleep(50_000)
            }
        }
    }
}

/// Opens an embedded terminal in a floating window — the rail's one window-portal now that the
/// Foundation sections render in the content area. `cwd` defaults to the open project's root.
enum TerminalPortal {
    private static var windows: [NSWindow] = []

    @MainActor
    static func open(cwd: String?) {
        present(title: "Terminal", frame: NSRect(x: 0, y: 0, width: 900, height: 600)) {
            TerminalView(cwd: cwd)
        } onClose: { window in
            windows.removeAll { $0 === window }
        }
    }

    /// The one window-plumbing, shared by the rail's Terminal and the Monitor: a titled, key
    /// window with a SwiftUI root, released by hand so closing it does not deallocate the view
    /// under its own delegate.
    @MainActor
    @discardableResult
    static func present<Content: View>(
        title: String,
        frame: NSRect,
        @ViewBuilder content: () -> Content,
        onClose: @escaping (NSWindow) -> Void
    ) -> NSWindow {
        let w = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered, defer: false
        )
        w.title = title
        w.isReleasedWhenClosed = false
        w.contentViewController = NSHostingController(rootView: content())
        w.setContentSize(frame.size)
        if let m = NSApp.mainWindow?.frame {
            w.setFrameOrigin(NSPoint(x: m.midX - frame.width / 2, y: m.midY - frame.height / 2))
        } else {
            w.center()
        }
        w.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: w, queue: .main
        ) { note in
            guard let closed = note.object as? NSWindow else { return }
            onClose(closed)
        }
        return w
    }
}

/// The **Monitor** window: the board's serial console, run as `idf.py monitor` in a PTY.
///
/// It is the rail's terminal with a different launch, not a second console implementation:
/// SwiftTerm renders the monitor's ANSI output and forwards Ctrl+] to it, so quitting is the same
/// keystroke `idf.py monitor` documents. The command and its ESP-IDF environment come from the
/// core (`SpireIdfMonitor`), so the monitor and `build_flash` run the **same** install — the
/// flash installs the image and the monitor shows what it prints, in one loop.
///
/// **One window per project.** A second click focuses the running monitor instead of opening a
/// second PTY that would fight the first for the serial port.
enum MonitorPortal {
    private static var windows: [String: NSWindow] = [:]

    @MainActor
    static func open(project: String) {
        if let existing = windows[project], existing.isVisible {
            existing.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        // Fall back to a shell when the core is unreachable: a shell searches `PATH` and prints
        // the reason (`idf.py: command not found`), where a PTY started by `execve` on a bare
        // name would be a window with no output at all.
        let command = SpireIdfMonitor.command(forProject: project)
            ?? SpireIdfMonitor.Command(
                program: "/bin/zsh",
                args: ["-l", "-c", "exec idf.py monitor"],
                environment: [],
                cwd: project)
        let name = URL(fileURLWithPath: project).lastPathComponent
        windows[project] = TerminalPortal.present(
            title: "Monitor — \(name.isEmpty ? project : name)",
            frame: NSRect(x: 0, y: 0, width: 920, height: 560)
        ) {
            TerminalView(
                program: command.program,
                args: command.args,
                environment: command.environment,
                cwd: command.cwd
            )
        } onClose: { window in
            windows = windows.filter { $0.value !== window }
        }
    }
}