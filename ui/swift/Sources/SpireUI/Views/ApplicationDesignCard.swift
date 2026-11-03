import SwiftUI
import AppKit
import UniformTypeIdentifiers

/// **The application's design, in the pane that owns the tree** — and, when it has none, the way to
/// give it one.
///
/// An ESP-IDF application is created as a **skeleton**: named, placed and built against a library, and
/// carrying no composition. That is deliberate — the file states what the application *is*, so a
/// scaffold that wrote an empty one would be a tree claiming a design it does not have, and this card
/// could no longer tell an undesigned application from a designed one. What the skeleton is missing is
/// the design, and this is where it is added: open the `composition.spire` that states it, review it,
/// and *Scaffold in detail* — the pipeline that applies the design to the library, writes the tree
/// from it, fills it, checks the tree against it, settles its managed dependencies and builds.
///
/// The pipeline is `ApplicationAuthoring`, the same one a creation runs when it is handed a design, so
/// "designed at creation" and "designed in the project" are one pipeline over one root rather than two
/// implementations that would have to be kept saying the same thing. The scaffold is idempotent over
/// an existing root by the core's own rule (`idf_projects::design_for_scaffold` never renders over a
/// composition the tree states), which is what makes the second door safe.
///
/// A designed application keeps exactly the surface it had: the design, named in the pane, one click
/// away, read-only. This card only *becomes* something when there is something to do.
struct ApplicationDesignCard: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    /// The open project — its root is the tree the design is written into.
    let project: ProjectInfo

    @State private var authoring = ApplicationAuthoring()
    /// Whether the tree states a design of its own. `nil` while it is being read: the card says
    /// nothing about the design before it knows.
    @State private var hasDesign: Bool?
    @State private var readFailure: String?
    @State private var reading = true

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header

            if reading {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Reading the design…").font(.appSmall).foregroundStyle(theme.textSecondary)
                }
            } else if let readFailure {
                Text("The application's design could not be read: \(readFailure)")
                    .font(.appSmall)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                Button("Try again") { Task { await read() } }
                    .buttonStyle(QuietButtonStyle())
            } else if hasDesign == true {
                // Nothing to add: the tree states its design, and the design is read-only here.
                Text("This application states its design in `composition.spire`. The units below are "
                     + "written from it, and it is changed by editing that file.")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                // **The run that just designed it, named once.** The phases themselves were the log
                // above; this is the one line that says the pipeline finished, because a card that
                // suddenly reads "designed" with no word about the build leaves a person wondering
                // whether anything happened. `progress` is cleared on every failure path, so it is
                // only ever here on a run that reached its end.
                if let progress = authoring.progress, !authoring.isCreating {
                    Text(progress)
                        .font(.appMicro)
                        .foregroundStyle(theme.textTertiary)
                        .textSelection(.enabled)
                }
            } else {
                undesigned
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
        .task(id: project.root) { await read() }
    }

    // MARK: - Header

    /// The design's own header row: what the application is written from, and the ways to look at it.
    ///
    /// It sits at the top of the pane, above the components and the actions, because the units below
    /// it are *written from* this design — the thing a Write is written from is worth offering before
    /// it, not only through a file a person has to know to open.
    private var header: some View {
        HStack(spacing: 8) {
            Image(systemName: "ruler")
                .font(.appSmall)
                .foregroundStyle(theme.accent)
            Text("Application design")
                .font(.appHeading)
            Spacer(minLength: 0)
            // A designed application is read-only here — that is the surface it has always had.
            if hasDesign == true {
                Button {
                    CompositionViewerPortal.open(bridge: bridge, theme: theme, root: project.root)
                } label: {
                    Label("View design", systemImage: "doc.text.magnifyingglass")
                        .font(.appSmall)
                }
                .buttonStyle(QuietButtonStyle())
                .help("The composition this application is written from — read-only")
            } else if hasDesign == false, authoring.reviewed != nil {
                Button("Open another…") { authoring.clearReview(); chooseComposition() }
                    .buttonStyle(QuietButtonStyle())
                    .disabled(authoring.isCreating)
            }
        }
    }

    // MARK: - No design yet

    /// **The step the skeleton was created for.** What is offered, what was opened, and the run.
    @ViewBuilder
    private var undesigned: some View {
        if let reviewed = authoring.reviewed {
            Text("Opened from \(reviewed.composition) — the design below is that file's.")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .lineLimit(2)
                .truncationMode(.middle)
                .textSelection(.enabled)
            DesignReviewView(design: reviewed.design)
        } else {
            Text("This application has no composition yet: it is a skeleton, and the tree states no "
                 + "design. Open the `composition.spire` that says what it is — reviewing it is the "
                 + "check — and “Scaffold in detail” then applies its components to the library, "
                 + "writes the tree from it, fills it, checks the tree against it and builds it.")
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 2)
            Button {
                chooseComposition()
            } label: {
                Label("Open composition.spire…", systemImage: "doc.badge.plus")
                    .font(.appSmall)
            }
            .buttonStyle(PrimaryButtonStyle(theme: theme))
            .disabled(authoring.isCreating)
        }

        if authoring.isCreating {
            running
        }

        if let failure = authoring.failure {
            Text(failure)
                .font(.appSmall)
                .foregroundStyle(.red)
                .lineLimit(24)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
        }
        // The core's own words, when the tree already had a design. Not a failure — see
        // `ApplicationAuthoring.designWarning` — but the one thing about the run worth naming.
        if let designWarning = authoring.designWarning {
            Text(designWarning)
                .font(.appMicro)
                .foregroundStyle(.orange)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
        }

        creationLogView

        if authoring.reviewed != nil, !authoring.isCreating {
            Button {
                scaffoldInDetail()
            } label: {
                Label("Scaffold in detail", systemImage: "square.stack.3d.up")
                    .font(.appSmall)
            }
            .buttonStyle(PrimaryButtonStyle(theme: theme))
            .help("Apply the design to the library, scaffold this tree from it, fill, check and build")
        }
    }

    /// What the run is doing right now.
    private var running: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(authoring.progress ?? "Scaffolding…")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
            }
            // Why a first build is slow, in the terms the *finalized* manifest settled — see
            // `ApplicationAuthoring.firstBuildNote`.
            if authoring.firstBuild, let note = authoring.firstBuildNote {
                Text(note)
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let liveBuildLine = authoring.liveBuildLine {
                Text(liveBuildLine)
                    .font(.appMicro.monospaced())
                    .foregroundStyle(theme.textTertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }
        }
    }

    /// The account of the run: every phase, its stamp, and how long it took.
    ///
    /// Same data and same shape as the creation sheet's — the log is the pipeline's, and a person who
    /// watched a creation should recognize the account of a scaffold-in-detail.
    @ViewBuilder
    private var creationLogView: some View {
        if !authoring.creationLog.isEmpty {
            ScrollView {
                VStack(alignment: .leading, spacing: 1) {
                    ForEach(authoring.creationLog) { line in
                        Text(line.rendered)
                            .font(.appMicro.monospaced())
                            .foregroundStyle(colour(for: line.kind))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .padding(8)
            }
            .frame(height: 160)
            .fieldWell()
        }
    }

    private func colour(for kind: ApplicationAuthoring.CreationLogLine.Kind) -> Color {
        switch kind {
        case .phase: return theme.textSecondary
        case .done, .ok: return theme.textTertiary
        case .failed: return .red
        }
    }

    // MARK: - The two actions

    /// **Open a `composition.spire`.** The panel, the read, and the core's own judgement of the file.
    ///
    /// The parse and the six rules are the core's (`createProject/ParseComposition`), deliberately: a
    /// second YAML reader in Swift would be a second, drifting answer to what a composition is, and the
    /// rule that matters is that a file opened here is held to exactly what one on a project tree is. A
    /// file that does not parse, or does not hold together, is refused by name and nothing is written —
    /// the file is the thing to fix.
    private func chooseComposition() {
        NSApp.activate(ignoringOtherApps: true)

        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = "Choose the composition that states this application's design"
        panel.directoryURL = URL(fileURLWithPath: project.root)
        // `.spire` is unregistered on a fresh machine, so a `composition.spire` is undifferentiated
        // data to the system — filtering to `.yaml`/`.text` would grey out the very file this is for.
        // So the filter is asked for only when the system knows the type, and otherwise the panel is
        // left open: the core refuses anything that is not a composition, by name, which is a better
        // answer than a file a person cannot select.
        if let spire = UTType(filenameExtension: "spire") {
            panel.allowedContentTypes = [spire, .yaml, .json, .plainText, .text]
        }

        guard panel.runModal() == .OK, let url = panel.url else { return }
        let name = url.lastPathComponent
        let text: String
        do {
            text = try String(contentsOf: url, encoding: .utf8)
        } catch {
            authoring.reportOpenFailure("\(name) could not be read: \(error.localizedDescription)")
            return
        }
        Task { await authoring.openComposition(bridge: bridge, text: text, name: name) }
    }

    /// **Scaffold it in detail**: the reviewed design, applied to this tree.
    ///
    /// One call, because the pipeline is the same one a creation runs — apply the design to the
    /// library, scaffold from the spec that was approved, fill it, check the tree against it, settle
    /// the managed dependencies, build. What makes it safe over a tree that already exists is the
    /// core's own rule: a tree carrying a composition decides, and a scaffold never renders over it.
    ///
    /// Its product is a *running project*, so a success re-reads the project rather than closing
    /// anything: the pane flips to the designed surface and the navigator gains the units the design
    /// named.
    private func scaffoldInDetail() {
        guard let reviewed = authoring.reviewed else { return }
        Task {
            let outcome = await authoring.run(
                bridge: bridge,
                root: project.root,
                projectName: (project.root as NSString).lastPathComponent,
                structure: ApplicationAuthoring.applicationStructure,
                // The library a creation would have defaulted to. The tree does not record one, so the
                // default is the only answer that is not a guess — and it is the same tree the
                // `spire-idf` corpus names, which is what the fill reads the components' own
                // `SPIRE.md` from.
                libraryRoot: CreateProjectSheet.defaultLibrary(
                    for: ApplicationAuthoring.applicationStructure
                ),
                design: reviewed
            )
            guard outcome == .created else { return }
            // The tree changed under the pane: the units are new, the composition is new, and the
            // design is no longer missing. Reading both back is what makes the card say so.
            await bridge.reanalyzeQuietly(root: project.root)
            await read()
        }
    }

    // MARK: - Reading the tree

    /// Whether this tree states a design — `project/applicationDesign`, which answers `design == nil`
    /// (and no error) for an application that has none.
    private func read() async {
        reading = true
        let found = await bridge.fetchApplicationDesign(root: project.root)
        await MainActor.run {
            readFailure = found.error
            hasDesign = found.design != nil
            reading = false
        }
    }
}

