import SwiftUI
import AppKit
import Combine

/// A project delete waiting for confirmation, from the project's own chrome.
private struct PendingProjectDelete: Identifiable {
    let id = UUID()
    let root: String
    let name: String
}

/// Root content view: a CONSTANT window shell around two worlds.
///
///   ┌──────────────────────────────────────────────────────────┐
///   │   Foundation  Project                    Spire ESP-IDF ⚒ │  ← workspace bar
///   ├──────┬──────────────────┬──────┬────────────────────────┤
///   │ icons│  workspace       │ ▍ |  │ actions (ContextPane)   │
///   └──────┴──────────────────┴──────┴────────────────────────┘
///   │ status bar                                               │
///
/// **Foundation** is what the boards and chips *are*: the configuration viewer, the tools, the
/// component library (read-only) and the knowledge corpus, as labeled sections of one workspace.
/// **Project** is what you are building with them: the workspace pane, its divider and the
/// contextual actions beside it — a pure function of `bridge.state` + `bridge.currentMode`.
///
/// Only the content area changes with the world. The workspace bar, the icon rail and the status
/// bar are the application's own chrome and stay put. The rail is chrome only — Settings,
/// Terminal, Appearance — because the Foundation sections have names, and a rail of glyphs cannot
/// say which glyph asks which question.
struct ContentView: View {
    /// The bridge is owned by ContentView as @State so SwiftUI's observation
    /// wiring is guaranteed. This is the SAME singleton instance that menu
    /// commands reference, and also the one injected into child views via .environment.
    @State private var bridge = SpireBridge.shared
    @Environment(AppTheme.self) private var theme

    /// Left-pane fraction of the pane AREA (after the icon sidebar),
    /// anchored for smooth dragging. Default 0.5 = a true 50:50 split.
    @State private var leftFrac: CGFloat = 0.5
    /// The fraction committed when a drag ends; drags are offsets from this.
    @State private var committedLeftFrac: CGFloat = 0.5

    /// The pending coalesced re-analysis for component rows, held so a burst of watcher
    /// events replaces the previous one instead of stacking scans.
    @State private var componentRescanTask: Task<Void, Never>?

    /// Which workspace word the pointer is over, so the inactive one can brighten.
    ///
    /// Only the inactive word uses it: the current world is already the loudest thing in the bar.
    @State private var hoveringWorkspace: Workspace?

    /// The project the delete button would remove, pending the destructive confirmation.
    @State private var pendingProjectDelete: PendingProjectDelete?

    private let dividerWidth: CGFloat = 4

    var body: some View {
        VStack(spacing: 0) {
            // ── Workspace bar (constant shell) ──
            // The one top-level choice: what the window is *about* right now.
            workspaceBar
            Divider().overlay(theme.divider)

            GeometryReader { geo in
                let totalW = geo.size.width
                // Pane AREA = window minus the icon sidebar + its divider.
                let sidebar = 48.0 + 1.0
                let available = max(200, totalW - sidebar)
                let leftW = max(320, min(available - 340, available * leftFrac))
                let rightW = max(340, available - leftW - dividerWidth)

                HStack(spacing: 0) {
                    // ── Icon sidebar (constant shell) ──
                    iconSidebar
                    Divider().overlay(theme.divider)

                    switch bridge.workspace {
                    case .foundation:
                        // ── Foundation: its own labeled sections, project-independent ──
                        FoundationView(section: Binding(
                            get: { bridge.foundationSection },
                            set: { bridge.foundationSection = $0 }
                        ))
                        .frame(maxWidth: .infinity, maxHeight: .infinity)

                    case .project:
                        if case .unconnected = bridge.state {
                            // The welcome screen is **one pane**. Nothing on it is about a project,
                            // so there is no workspace to split and no project actions to offer
                            // beside it — Open and New are both right there, side by side.
                            WelcomeView()
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                        } else {
                            // ── Left pane: project details / workspace (state-driven) ──
                            workspacePane
                                .frame(width: leftW)
                                .frame(maxHeight: .infinity)

                            // Draggable vertical divider.
                            divider
                                .frame(width: dividerWidth)
                                .gesture(dragDivider(totalW: totalW))

                            // ── Right pane: contextual actions (state-driven) ──
                            ContextActionPane(
                                selectedSubproject: bridge.selectedSubproject,
                                selectedBuildTarget: bridge.selectedBuildTarget
                            )
                                .frame(width: rightW)
                                .frame(maxHeight: .infinity)
                        }
                    }
                }
            }

            // ── Bottom status bar (constant shell) ──
            Divider().overlay(theme.divider)
            statusBar
        }
        .environment(bridge)
        .background(theme.background)
        // ── Floating assistant panel (View ▸ Toggle Chat, ⌘⇧C) ──
        // The inline composer sits at the bottom of the Actions pane, so this is the always-reachable
        // home of the chat: the same `ChatPanelView`, floated over the window and non-modal, so a
        // capture's tool activity stays watchable while the conversation runs.
        .overlay(alignment: .trailing) {
            if bridge.showChat {
                ChatPanelView(onClose: { bridge.showChat = false })
                    .frame(width: 420)
                    .frame(maxHeight: .infinity)
                    .padding(.vertical, 12)
                    .padding(.trailing, 12)
                    .transition(.move(edge: .trailing).combined(with: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.15), value: bridge.showChat)
        .onAppear {
            Task { await bridge.fetchLlmConfig() }
        }
        // Deleting a project — its graph and its files in one step — is asked from the project's own
        // chrome, not the choose-project screen. The confirmation stands in front of it because it
        // removes the project folder.
        .alert(item: $pendingProjectDelete) { pending in
            Alert(
                title: Text("Delete “\(pending.name)”?"),
                message: Text(
                    "This removes the project folder and all of its Spire records (graph store, logs and snapshots). This cannot be undone."
                ),
                primaryButton: .destructive(Text("Delete Project")) {
                    Task { await bridge.deleteProject(root: pending.root) }
                },
                secondaryButton: .cancel()
            )
        }
        // Closing the window quits the app (`applicationShouldTerminateAfterLastWindowClosed` in
        // `AppDelegate`), so this reset is only insurance: if the scene ever goes away *without*
        // the app quitting, the next window opens on the welcome screen, not a stale project.
        .onDisappear {
            bridge.closeProject()
        }
        .task {
            // Verify the Rust core is reachable on launch. If the dylib
            // is missing or the core can't respond, surface an actionable
            // error instead of a generic failure.
            await bridge.checkConnection()

            // Reconcile the recent-projects list against the disk once at startup: a record whose
            // files are gone is dropped, and a directory whose graph is gone is imported. Runs
            // before anything is open — the core's import refuses while a project is open.
            await bridge.reconcileProjects()

            // Push-driven UI refresh: the Rust file-watcher actor pushes
            // file-change events through the FFI; each arrives here and we
            // refresh the observable project state (no polling).
            for await event in bridge.eventStream() {
                // Directory tree updates are pure structure — patch in-place,
                // no analyzer round-trip. Re-assign the .idle payload to
                // trigger @Observable re-render.
                if case .idle(var info) = bridge.state {
                    info.apply(event: event)
                    bridge.state = .idle(info)

                    // A write under `components/` moves a row's dots (fill, freshness, gate)
                    // however it was issued — the pane's Write, a chat/MCP edit, or a hand
                    // edit on disk — and every one of those touches disk and fires this
                    // watcher. Re-read them; the navigator keys its read on the tick.
                    // Dots and re-analysis belong to the Project world. Foundation's library view
                    // is read-only, so spending an analyzer scan on a tree nobody is editing is
                    // work without a reader; the tree itself still patches in place above.
                    if bridge.workspace == .project, info.isComponentPath(event.path) {
                        bridge.componentStatusTick &+= 1

                        // Only a component *directory* appearing or disappearing changes the
                        // row list itself, and only the analyzer can see that — so re-run it,
                        // coalesced, rather than on every file of one write.
                        if info.isComponentBoundaryEvent(event) {
                            scheduleComponentRescan(root: info.root)
                        }
                    }
                }
            }
        }
        // ── macOS menu-bar commands ──
        // MenuCommand notifications are observed by SpireBridge for the entire
        // app lifetime, so they work even when no window is displayed. Here we
        // only present the Settings sheet bound to the bridge state set by the
        // menu-bar command.
        .sheet(isPresented: Binding(
            get: { bridge.showSettings },
            set: { bridge.showSettings = $0 }
        )) {
            LLMSettingsView()
                .environment(bridge)
        }
        // The **Add board** / **Add chip** capture conversation, as a sheet of its own.
        //
        // It is presented here, at the root, rather than by an entry point: "Add board…" exists in
        // the chat header and on the Boards screen, "Add chip…" on the Chips screen, and every one
        // of them opens this same sheet. A sheet rather than the floating chat panel because a
        // capture needs room to be answered in — the panel is 420pt wide, and the inline chat caps
        // its transcript at 180pt with an unfocused composer.
        .sheet(isPresented: Binding(
            get: { bridge.showCaptureDialog },
            set: { bridge.showCaptureDialog = $0 }
        )) {
            CaptureDialog(title: bridge.captureDialogTitle)
                .environment(bridge)
        }
        // Open-project AppSpec design session (scaffold-first: the design
        // persists into the project graph of the already-open project). It is
        // opened as a large resizable floating window — a sheet is capped at
        // the main window's size, which is too small for the brainstorm text.
        .onReceive(NotificationCenter.default.publisher(for: MenuCommand.designSpec)) { _ in
            let name = bridge.designProjectName
            if !name.isEmpty {
                SpecDesignPortal.open(bridge: bridge, theme: theme, projectName: name)
            }
        }
    }

    // MARK: - Workspace bar (constant shell)

    /// The top-level switch between the two worlds.
    ///
    /// Two words rather than a segmented control: the choice is not one of the Foundation sections,
    /// and it is not a project mode — it is the frame around both, so the bar itself should say
    /// which frame you are in. Both words are the same size; the current world is the green one and
    /// the other is muted until you reach for it, so a glance answers "which world is this?" without
    /// reading a control's selection.
    ///
    /// The far right end carries the application's own name: the wordmark and its orange hammer,
    /// which used to sit as a masthead on the welcome screen. It belongs here rather than on one
    /// screen because it names the *application*, not a project — the same reason the icon rail and
    /// the status bar never move with the world. It stays quiet so the two worlds remain the loudest
    /// thing in the bar.
    private var workspaceBar: some View {
        HStack(spacing: 16) {
            ForEach(Workspace.allCases) { workspace in
                workspaceWord(workspace)
            }

            Spacer(minLength: 0)

            brandLockup
        }
        .padding(.horizontal, 14)
        .frame(height: 44)
        .background(theme.surface)
    }

    /// The app's name in the right end of the bar: "Spire ESP-IDF" and the orange hammer.
    ///
    /// Sized to sit inside the existing 44 pt bar rather than to enlarge it — a tool mark, not a
    /// title. The world words stay larger, so the bar still reads as two choices with a signature
    /// at the end instead of as a title bar.
    private var brandLockup: some View {
        HStack(spacing: 6) {
            Text("Spire ESP-IDF")
                .font(.appBody.weight(.semibold))
                .foregroundStyle(.white)
                .lineLimit(1)
                .fixedSize()
            Image(systemName: "hammer.fill")
                .font(.appHeading)
                .foregroundStyle(.orange)
        }
        .help("Spire ESP-IDF")
    }

    /// One world's word in the bar.
    ///
    /// Plain text, no chrome: the whole word is the hit target, and colour alone carries the state —
    /// green for the world you are in, muted for the one you are not. Both words are the same size
    /// and weight, so the bar reads as two names rather than as a control with a selection. A
    /// mouse-over brightens the muted word, so dimming the option you are *not* in reads as "the
    /// other choice" rather than as a disabled label.
    private func workspaceWord(_ workspace: Workspace) -> some View {
        let active = workspace == bridge.workspace
        let hovering = hoveringWorkspace == workspace
        return Button {
            bridge.workspace = workspace
        } label: {
            Text(workspace.rawValue)
                .font(.appTitle2)
                .foregroundStyle(active ? theme.accent : (hovering ? theme.textSecondary : theme.textTertiary))
                .lineLimit(1)
                .padding(.vertical, 6)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { inside in
            if inside {
                hoveringWorkspace = workspace
            } else if hoveringWorkspace == workspace {
                hoveringWorkspace = nil
            }
        }
        .help(workspace.summary)
    }

    // MARK: - Left pane: state-driven content

    @ViewBuilder
    private var workspacePane: some View {
        switch bridge.state {
        case .unconnected:
            // Unreachable: `body` shows `WelcomeView` full-width in this state, beside the icon bar
            // and without the pane split. Kept as an explicit case rather than a `default`, so a new
            // state has to be answered here rather than silently inheriting this one.
            EmptyView()
        case .opening:
            progressPane("Opening project…")
        case .creating, .scaffolding, .filling:
            progressPane("Setting up project…")
        case .error(let message):
            errorPane(message)
        case .idle(let project):
            if project.isEmpty {
                emptyDetailsPane
            } else {
                // Mode switch — still driven by state, no ad-hoc flags.
                switch bridge.currentMode {
                case .explorer:
                    FileExplorerView(project: project)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                case .project, .planning:
                    // The full project workspace: Analysis (top-left of the
                    // left half) + Sources (bottom-left) + Dependencies
                    // (bottom-right), with its draggable splitters.
                    MainView(project: project)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
    }

    /// Coalesce the burst of watcher events one component write produces into a **single**
    /// re-analysis.
    ///
    /// Adding or removing a component writes several files (skeleton, header, test, the
    /// library's `CMakeLists.txt`), and the watcher reports each one. Waiting briefly means
    /// the analyzer runs once, after the dust settles, instead of once per file; a newer
    /// boundary event cancels the pending scan and its own wait starts fresh.
    private func scheduleComponentRescan(root: String) {
        componentRescanTask?.cancel()
        componentRescanTask = Task {
            // Short enough to feel immediate, long enough to swallow a multi-file write.
            try? await Task.sleep(nanoseconds: 400_000_000)
            guard !Task.isCancelled else { return }
            await bridge.reanalyzeQuietly(root: root)
        }
    }

    // MARK: - Placeholders

    private var emptyDetailsPane: some View {
        VStack(spacing: 12) {
            Image(systemName: "hammer")
                .font(.appSize(44))
                .foregroundStyle(theme.divider)
            Text("No project loaded")
                .font(.appTitle3.weight(.semibold))
                .foregroundStyle(theme.textSecondary)
            Text("Open or create a project from the Actions pane.")
                .font(.appSmall)
                .foregroundStyle(theme.textTertiary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.background)
    }

    private func progressPane(_ text: String) -> some View {
        VStack(spacing: 12) {
            ProgressView()
                .scaleEffect(1.2)
            Text(text)
                .font(.appSubheading)
                .foregroundStyle(theme.textSecondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.background)
    }

    private func errorPane(_ message: String) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.appSize(36))
                .foregroundStyle(.orange)
            Text("Connection Error")
                .font(.appHeading)
            Text(message)
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 20)
            Button("Retry") {
                Task { await bridge.checkConnection() }
            }
            .buttonStyle(PrimaryButtonStyle(theme: theme))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.background)
    }

    // MARK: - Icon sidebar (constant shell)

    /// The application's own chrome, in a 48px rail: a shell in the open project's root, the LLM
    /// settings sheet, and the appearance menu.
    ///
    /// The Foundation sections are **not** here. They are the Foundation workspace's navigation,
    /// and they are labeled there — four glyphs on a rail could only say "there are four", which
    /// is the thing the sections exist to say better.
    private var iconSidebar: some View {
        VStack(spacing: ControlMetrics.spacing) {
            // Interactive shell in the open project's root (or home if none).
            sidebarButton(icon: "terminal", title: "Terminal") {
                let cwd: String? = {
                    if case .idle(let project) = bridge.state {
                        return project.root
                    }
                    return nil
                }()
                TerminalPortal.open(cwd: cwd)
            }
            sidebarButton(icon: "gearshape", title: "LLM Settings") {
                bridge.showSettings = true
            }
            Menu {
                Picker("Theme", selection: Binding(
                    get: { theme.tier },
                    set: { theme.tier = $0 }
                )) {
                    ForEach(AppTheme.Tier.allCases) { tier in
                        Label(tier.displayName, systemImage: tier.systemImage)
                            .tag(tier)
                    }
                }
                .labelsHidden()
            } label: {
                Image(systemName: theme.effectiveTier.systemImage)
                    .font(.appSize(18))
                    .foregroundStyle(theme.textPrimary)
                    .frame(width: 34, height: 34)
                    .background(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                        .fill(theme.buttonBackground))
                    .overlay(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                        .stroke(theme.border, lineWidth: 0.5))
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help("Appearance: \(theme.effectiveTier.displayName)")

            Spacer()
        }
        .padding(.vertical, 8)
        .frame(width: 48)
        .background(theme.surface)
    }

    private func sidebarButton(icon: String, title: String, active: Bool = false,
                               action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.appSize(18))
                .foregroundStyle(active ? theme.accent : theme.textPrimary)
                .frame(width: 34, height: 34)
                .background(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .fill(active ? theme.accentBackground : theme.buttonBackground))
                .overlay(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .stroke(theme.border, lineWidth: active ? 1 : 0.5))
        }
        .buttonStyle(.plain)
        .help(title)
    }

    // MARK: - Bottom status bar (constant shell)

    private var statusBar: some View {
        HStack(spacing: 10) {
            if bridge.workspace == .foundation {
                // The status bar says which world it is describing, because the same rail and the
                // same bar are around both — and in Foundation there is no project to name.
                Label("Foundation", systemImage: "square.stack.3d.up")
                Text("• \(bridge.foundationSection.rawValue)")
                    .foregroundStyle(theme.textSecondary)
            } else {
                switch bridge.state {
                case .unconnected:
                    Label("No project", systemImage: "tray")
                case .opening:
                    Label("Opening…", systemImage: "arrow.down.circle")
                case .creating, .scaffolding, .filling:
                    Label("New project", systemImage: "hammer.badge.plus")
                case .error:
                    Label("Connection error", systemImage: "exclamationmark.triangle")
                case .idle(let project):
                    Label(project.name, systemImage: "folder")
                    // Close the project in place, back to the welcome screen. It sits beside the
                    // name it would close, where the project is named, so closing never means
                    // closing the window.
                    Button { bridge.closeProject() } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.appSize(11))
                            .foregroundStyle(theme.textTertiary)
                    }
                    .buttonStyle(.plain)
                    .help("Close project")
                    // Delete the project — graph and files in one step — from the project's own
                    // chrome, not the choose-project screen. A confirmation stands in front of it
                    // because it removes the project folder.
                    Button {
                        pendingProjectDelete = PendingProjectDelete(
                            root: project.root,
                            name: project.name
                        )
                    } label: {
                        Image(systemName: "trash")
                            .font(.appSize(11))
                            .foregroundStyle(theme.textTertiary)
                    }
                    .buttonStyle(.plain)
                    .help("Delete project…")
                    if let sub = bridge.selectedSubproject {
                        Text("• \(sub.name)").foregroundStyle(theme.textSecondary)
                    }
                    if let target = bridge.selectedBuildTarget {
                        Text("• \(target)").foregroundStyle(theme.textSecondary)
                    }
                }
            }
            Spacer()
            if bridge.isProcessing {
                ProgressView().controlSize(.small)
            }
        }
        .font(.appSmall)
        .padding(.horizontal, 10)
        .frame(height: 28)
        .background(theme.surface)
    }

    // MARK: - Divider

    private var divider: some View {
        Rectangle()
            .fill(theme.divider)
            .contentShape(Rectangle().inset(by: -6))
            .onHover { hovering in
                if hovering {
                    NSCursor.resizeLeftRight.push()
                } else {
                    NSCursor.pop()
                }
            }
    }

    private func dragDivider(totalW: CGFloat) -> some Gesture {
        // Pane area excludes the icon sidebar + its divider.
        let sidebar = 48.0 + 1.0
        let available = max(200, totalW - sidebar)
        return DragGesture(minimumDistance: 0)
            .onChanged { value in
                let delta = value.translation.width / max(available, 1)
                leftFrac = min(max(0.30, committedLeftFrac + delta), 0.75)
            }
            .onEnded { _ in
                committedLeftFrac = leftFrac
            }
    }
}

#Preview {
    ContentView()
        .frame(width: 1280, height: 820)
}