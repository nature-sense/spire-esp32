import SwiftUI
import AppKit

/// The one thing a project type needs before it exists: **a name, and somewhere to put it**.
///
/// Not a wizard. The type was decided by the row that opened this, and asking again would be the tree
/// of questions the flat list replaced. What is left is a name and a location — and the location is
/// not even asked when the folder is already open, because an empty project being given a structure knows
/// where it lives.
///
/// **Every type fills in the same form.** It used to be two: an ESP-IDF **application** opened on its
/// `composition.spire`, because its product is a composition and a person was asked to approve a
/// decomposition before a tree describing it existed. That made the row's first question a *file*, so
/// an application could not be created the way every other project is — and a design written before
/// the tree existed belonged to no project, no library and no board yet. An application is now
/// created as a **skeleton**: named, placed and built against a library, like everything else, and
/// designed *inside* that skeleton by the pane that owns the tree (`ApplicationDesignCard`). The
/// review still comes before the fill and the build; it comes after the tree, which is where the file
/// it approves actually lives.
///
/// One consequence is worth stating because it is a rule and not an accident: a skeleton is
/// scaffolded with **no** composition. The application states no design until a person gives it one,
/// and the pane that offers that is the one thing that can tell a designed application from an
/// undesigned one.
struct CreateProjectSheet: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme
    @Environment(\.dismiss) private var dismiss

    let type: ProjectType
    /// The `ProjectStructure` key the row carried, passed rather than read off `type` so this sheet
    /// cannot be opened for a row that has none.
    let structure: String
    /// The directory the project goes in. Folded into the root as `<location>/<name>`, except when it
    /// is the project itself — an open, empty folder being given a structure — and then it is the root
    /// unchanged and the sheet stops asking.
    let fixedLocation: String?

    @State private var name: String
    @State private var location: String?
    @FocusState private var nameFocused: Bool

    /// The component library an ESP-IDF **application** is built against.
    ///
    /// Optional, and asked for here rather than assumed: an application that names no library still
    /// scaffolds — its `CMakeLists.txt` says "No library named" rather than reaching for a sibling
    /// that may not exist — but a library is the whole difference between an application that
    /// composes someone's components and one that has to grow its own.
    @State private var library: String?

    /// **The run**, when there is one. It owns the phases, the log and the failure; this sheet owns the
    /// name, the place and the library. Two views draw it — this sheet when an application is being
    /// created, `ApplicationDesignCard` when one is being designed in place — and neither owns it, so
    /// the account of a run is not something a control carries away with it.
    @State private var authoring = ApplicationAuthoring()

    init(type: ProjectType, structure: String, fixedLocation: String? = nil) {
        self.type = type
        self.structure = structure
        self.fixedLocation = fixedLocation
        // An open folder already has a name — its own — so the field starts filled in rather than
        // empty. It is still editable: the directory and the project's name are different things.
        _name = State(initialValue: fixedLocation.map { ($0 as NSString).lastPathComponent } ?? "")
        _location = State(initialValue: fixedLocation)
        // An application starts with the shared library already chosen; every other type has no field
        // for one. Still editable — see `defaultLibrary`.
        _library = State(initialValue: Self.defaultLibrary(for: structure))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text(type.title).font(.appTitle3.weight(.semibold))
                Text(type.subtitle).font(.appSmall).foregroundStyle(theme.textSecondary)
            }

            // The middle scrolls. A creation's own account — a phase per line, a build's live output
            // under it — is taller than the dialog, and the footer has to stay reachable whatever it
            // says. The short form still sizes to its fields.
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    nameField
                    if fixedLocation == nil { locationField }
                    if isApplication { libraryField }
                    if let root = resolvedRoot, nameIsValid {
                        Text("Creates \(root)")
                            .font(.appMicro)
                            .foregroundStyle(theme.textTertiary)
                            .lineLimit(2)
                            .truncationMode(.middle)
                    }

                    if authoring.isCreating { creatingPanel }

                    if let failure = authoring.failure {
                        Text(failure)
                            .font(.appSmall)
                            .foregroundStyle(.red)
                            // A build failure carries the toolchain's own text, and the note that names
                            // its fix — `make run-idf` — sits at the *end* of it, so the cap has to
                            // leave room for the whole diagnosis rather than cutting the one line worth
                            // acting on. The text is selectable and copies whole even where the sheet
                            // cannot draw all of it.
                            .lineLimit(24)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }

                    // **The core says the tree already had a design.** Not a failure — the tree keeps
                    // its design and the pipeline carries on — but the one thing about this run a
                    // person has to know, so it is drawn in the same place as a failure and in the same
                    // voice: amber, and selectable so it can be read and quoted rather than glanced at.
                    if let designWarning = authoring.designWarning {
                        Text(designWarning)
                            .font(.appMicro)
                            .foregroundStyle(.orange)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                    // **The core could not read a component's record.** The same amber and the same
                    // reason: not a failure, but a requirement a person wrote is not in this build and
                    // the core names which components lost one.
                    if let recordsWarning = authoring.recordsWarning {
                        Text(recordsWarning)
                            .font(.appMicro)
                            .foregroundStyle(.orange)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
            }
            .frame(maxHeight: .infinity)

            HStack(spacing: 8) {
                if authoring.isCreating {
                    ProgressView().controlSize(.small)
                }
                Spacer(minLength: 0)
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .disabled(authoring.isCreating)
                Button("Create") { create() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canProceed)
            }
        }
        .padding(20)
        .frame(width: isApplication ? 620 : 510)
        .frame(
            minHeight: sheetHeight.min,
            idealHeight: sheetHeight.ideal,
            maxHeight: sheetHeight.max
        )
        .background(theme.background)
    }

    // MARK: - The form

    private var nameField: some View {
        VStack(alignment: .leading, spacing: 6) {
            SectionHeading("Name")
            TextField("my-project", text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($nameFocused)
                .disabled(authoring.isCreating)
        }
        .onAppear { nameFocused = true }
    }

    private var locationField: some View {
        VStack(alignment: .leading, spacing: 6) {
            SectionHeading("Location")
            HStack(spacing: 8) {
                Text(location ?? "Not chosen")
                    .font(.appSmall)
                    .foregroundStyle(location == nil ? theme.textTertiary : theme.textSecondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button("Choose…") { chooseLocation() }
                    .disabled(authoring.isCreating)
            }
        }
    }

    private var libraryField: some View {
        VStack(alignment: .leading, spacing: 6) {
            SectionHeading("Component library")
            HStack(spacing: 8) {
                Text(library ?? "None — this application grows its own components")
                    .font(.appSmall)
                    .foregroundStyle(library == nil ? theme.textTertiary : theme.textSecondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button("Choose…") { chooseLibrary() }
                    .disabled(authoring.isCreating)
            }
            // A library is what the application composes. Saying where a design will be looked for
            // later belongs on the form that decides it, not in a pane a person reaches afterwards.
            Text("The application's components come from this library, and a composition opened "
                 + "in the project is applied to it.")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    // MARK: - Creating

    /// What the run is doing, and everything it has done. Shown under the form, because the form is
    /// still what the run was started from — the name and the place stay readable while the tree is
    /// being written.
    private var creatingPanel: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(authoring.progress ?? "Creating…")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
            }
            // **Why the wait is long, and what it is doing right now.** A first ESP-IDF build compiles
            // the framework — and, when the composition pinned one, a board's BSP and its whole
            // peripheral stack with it — from source, so it costs minutes where every later build costs
            // seconds. Said in the terms the *finalized* manifest settled, because a sensor-only
            // composition that pins nothing managed is the framework alone and naming a BSP it never
            // pulled is the kind of note a person stops believing.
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
            // The account of the wait: every phase, its stamp, and how long it took. This is what the
            // sheet was missing — a still spinner for a model call and a still spinner for a build look
            // the same, and the log is the one thing that tells them apart.
            creationLogView
        }
    }

    /// The log, as the sheet draws it: one monospaced line per phase, newest at the bottom.
    ///
    /// Auto-scrolled, because the interesting line is always the last one; selectable, because the
    /// reason a creation stopped is often a line a person wants to paste somewhere. Hidden while
    /// there is nothing to say, so a form that never creates does not grow a panel for no reason.
    @ViewBuilder
    private var creationLogView: some View {
        if !authoring.creationLog.isEmpty {
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 1) {
                        ForEach(authoring.creationLog) { line in
                            Text(line.rendered)
                                .font(.appMicro.monospaced())
                                .foregroundStyle(colour(for: line.kind))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .id(line.id)
                        }
                    }
                    .padding(8)
                }
                .frame(height: 180)
                // The creation log is text to read: the same well as a search field, not a tint of the
                // text colour mistaken for a surface.
                .fieldWell()
                .onChange(of: authoring.creationLog.last?.id) { _, _ in
                    // Keyed on the newest line's identity, not the count: once the log is at its cap
                    // the count stops changing and a count-keyed scroll would stop following it.
                    guard let last = authoring.creationLog.last else { return }
                    proxy.scrollTo(last.id, anchor: .bottom)
                }
            }
        }
    }

    /// How a log line is drawn: a failure is the one thing worth a colour, and a phase is told apart
    /// from its own result so the eye can find the boundaries.
    private func colour(for kind: ApplicationAuthoring.CreationLogLine.Kind) -> Color {
        switch kind {
        case .phase: return theme.textSecondary
        case .done, .ok: return theme.textTertiary
        case .failed: return .red
        }
    }

    // MARK: - Rules

    /// The one project type whose product is a *composition*: an ESP-IDF application is built against
    /// a component library, and naming it is what lets the library's `SPIRE.md` reach the model when
    /// the project is filled. Every other type is complete on its own.
    private static let applicationStructure = "idf_application"

    /// The library an ESP-IDF **application** is built against by default:
    /// this repository's vendored `idf/` tree, resolved by the core (`SpireCorePaths.libraryRoot`) so
    /// the sheet and the `spire-idf` corpus name the same tree. `nil` for every other type — they have
    /// no library field at all.
    ///
    /// A default rather than a blank, because the ordinary application *does* build on that library: an
    /// application that names no library has to grow its own copy of the framework and the drivers,
    /// which is the outcome the field exists to avoid. It stays editable — a library elsewhere is one
    /// click away.
    static func defaultLibrary(for structure: String) -> String? {
        guard structure == applicationStructure else { return nil }
        return SpireCorePaths.libraryRoot
    }

    private var trimmedName: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// A name has to be a name. A slash would turn it into a path — `<location>/a/b` — and the project
    /// would not be where the sheet said it would be.
    private var nameIsValid: Bool {
        !trimmedName.isEmpty && !trimmedName.contains("/") && !trimmedName.hasPrefix(".")
    }

    /// The directory the scaffold is written into. The core creates it if it does not exist, so this is
    /// `<location>/<name>` even on the first run.
    private var resolvedRoot: String? {
        if let fixedLocation { return fixedLocation }
        guard let location, nameIsValid else { return nil }
        return (location as NSString).appendingPathComponent(trimmedName)
    }

    private var canCreate: Bool { resolvedRoot != nil && nameIsValid && !authoring.isCreating }

    /// Whether this sheet is creating a *composition* — the one type that is handed a library, and so
    /// the one type whose scaffold has a `REQUIRES` to resolve.
    private var isApplication: Bool { structure == Self.applicationStructure }

    /// The dialog's height while a run is on screen, and `nil`/`nil`/`nil` while it is still the form.
    ///
    /// macOS sizes a sheet to the **fitting** size of its content, so a sheet with no height of its own
    /// is its fields plus a header and a footer. The run's account is taller than that and cannot be
    /// allowed to choose the height — a build's log grows a line at a time — so it is given one:
    /// `ideal` is what it opens at, and leaving `max` unbounded over a `ScrollView` that takes whatever
    /// is left is what lets a shorter window shrink it with the buttons still at the bottom.
    private var sheetHeight: (min: CGFloat?, ideal: CGFloat?, max: CGFloat?) {
        guard authoring.isCreating else { return (nil, nil, nil) }
        return (Self.tallSheetMinHeight, Self.tallSheetHeight, .infinity)
    }

    /// Tall enough to read the log in, short enough to open inside the window's 700pt minimum, with
    /// the scroll view absorbing whatever the window cannot give.
    private static let tallSheetHeight: CGFloat = 720
    private static let tallSheetMinHeight: CGFloat = 520

    /// The primary button's rule, as a **pure function** — `false` disables it.
    ///
    /// One rule for every project type, because there is now one form: the button creates, so it needs
    /// a name and a place to put the project. The composition is no longer a gate in front of it — an
    /// application is created as a skeleton and designed inside it — so nothing here branches by type.
    static func primaryEnabled(isCreating: Bool, canCreate: Bool) -> Bool {
        !isCreating && canCreate
    }

    private var canProceed: Bool {
        Self.primaryEnabled(isCreating: authoring.isCreating, canCreate: canCreate)
    }

    // MARK: - Choosing a place, and a library

    private func chooseLocation() {
        NSApp.activate(ignoringOtherApps: true)

        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        panel.prompt = "Choose"
        panel.message = "Choose the folder the project goes in"
        panel.directoryURL = location.map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.homeDirectoryForCurrentUser

        if panel.runModal() == .OK, let url = panel.url {
            location = url.path
        }
    }

    /// A library is a directory, like the location — its `SPIRE.md` is read from the root of it.
    private func chooseLibrary() {
        NSApp.activate(ignoringOtherApps: true)

        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.prompt = "Choose"
        panel.message = "Choose the component library this application is built against"
        panel.directoryURL = location.map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.homeDirectoryForCurrentUser

        if panel.runModal() == .OK, let url = panel.url {
            library = url.path
        }
    }

    // MARK: - Create

    /// Create it — **the skeleton, and nothing more**.
    ///
    /// A component library is complete when it is scaffolded. An ESP-IDF **application** is not: it is
    /// an application *of* a design, and this sheet no longer asks for one, so what it writes is the
    /// tree a design will be given to — a blank `app_main`, its `CMakeLists.txt`, its `sdkconfig`, and
    /// **no** `composition.spire`. The absence is the point: the file states what the application is,
    /// so a scaffold that wrote an empty one would be a tree claiming a design it does not have, and
    /// the pane that offers the design could no longer tell the two apart.
    ///
    /// The design is then `ApplicationDesignCard`'s, in the project this opens: open the composition,
    /// review it, and scaffold the tree *in detail* — the same pipeline this sheet runs when it is
    /// handed a design, over the root that already exists.
    private func create() {
        guard let root = resolvedRoot else { return }
        Task {
            let outcome = await authoring.run(
                bridge: bridge,
                root: root,
                projectName: trimmedName,
                structure: structure,
                libraryRoot: library,
                design: nil
            )
            // Only a creation that actually finished hands the person over. Anything else leaves the
            // sheet open on what stopped it — the message is the whole point of stopping here.
            guard outcome == .created else { return }
            await MainActor.run {
                dismiss()
                // A project that was just created is a project the user wants to be in.
                Task { await bridge.openProject(root: root) }
            }
        }
    }
}

