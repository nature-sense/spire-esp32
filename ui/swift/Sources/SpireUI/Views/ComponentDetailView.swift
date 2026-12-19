import SwiftUI

/// The right pane when a **component** is selected: what it is, and the one box that changes it.
///
/// This was a sheet before — `ComponentSheet` for a library's component, `UnitEditSheet` for an
/// application's unit. A sheet is the wrong structure for the one thing a person does while reading
/// the tree: the box is the component's workspace, so it stays open beside the navigator, starts
/// from the design's own words when the design has them, and the result of a Write is read under
/// the box rather than in a dialog that has to be reopened to try again.
///
/// What hangs off the box follows from what the component is:
///
///   • **Contract** sits above the box: the record's own words — the fill prose a Write starts
///     from, the invariants, the capabilities it provides, the device its facts come from —
///     readable, and revisable by the person who can see they are wrong. A fill only *reads* the
///     contract, so without this card the only door to it was a model's tool call.
///   • **Write** always runs the component's host test as its gate; naming a chip adds that
///     chip's build as a second gate. The result says what was checked.
///   • **History** is the recorded runs for this component — what was asked and what the gate did.
///   • **Remove** is the directory, refused when another component is built on it.
///
/// Under those three sits the pane's **activity log** — what a build, a test or a write is saying
/// right now. It is placed here, after the History control, because that is where a run started
/// from this component is watched; it is owned by the pane (not by this view) so its lines survive
/// a click to another component, and it grows downward from the control rather than above it.
///
/// A **framework** component has none of the three: it arrives complete, it is what the library
/// *is*, and both write and remove are refused if asked for anyway. Offering the buttons would be
/// inviting a refusal.
///
/// A component whose manifest **states no kind** has no box either, for a different reason: its spec
/// is implied from that line and its edit is constrained by it, so there is nothing to read and nothing to
/// write from. The pane says that instead of offering a Write whose only outcome is a refusal; the
/// directory can still be removed, which is the one action here that does not need a kind.
///
/// Both of those cases are listed apart in the navigator (**Shipped or unstated**), and **both open**:
/// what the row opens onto is this description — what the component is, where its sources are, and
/// what its manifest requires — rather than a box whose Write could only come back refused. Neither
/// gets a Write, and only the kind-less one keeps Remove, because a directory is the one thing about
/// it that does not need a kind.
///
/// The pane still answers when a component becomes held *after* it was selected: a selection survives
/// a re-analysis, and an edit that deletes the `SPIRE_COMPONENT_KIND` line leaves the pane describing a
/// component the list has since moved into the held group.
struct ComponentDetailView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    let project: ProjectInfo
    let component: SubprojectInfo

    /// The pane's activity log, rendered under the History control. Owned by `ContextActionPane`,
    /// not by this view, so its lines survive a click to another component.
    let activityLog: ActivityLogViewModel

    @State private var chip = ""
    @State private var chips: [Platform] = []
    @State private var described = ""
    /// Whether the box started from the design's own words rather than the person's typing.
    @State private var prefilled = false
    @State private var running = false
    @State private var step = ""
    @State private var failure: String?
    @State private var outcome: String?
    @State private var confirmingRemove = false
    @State private var showHistory = false
    /// What the graph says this component is — `nil` while it is being read, and set from the
    /// answer even when the component predates the graph (`stored == false`, implied from its tree).
    @State private var reading: ComponentSpecReading?

    /// The component's kind as the tree states it in its own `CMakeLists.txt` — `"driver"`,
    /// `"library"`, `"actor"` or `"stage"`.
    private var kind: String { component.componentKind ?? "" }

    /// A **unit** of the composition is an actor or a stage — the kinds the application's own
    /// fill wrote, and the only ones the design gives a sentence about to start the box from.
    private var isUnit: Bool { kind == "actor" || kind == "stage" }

    /// A shipped framework component is not the library's own work, so nothing here writes it.
    private var isFramework: Bool { component.componentFramework != nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            header
            details
            // The record's own finding, beside the facts it describes: a pane that showed a device and
            // the documents it stands on without saying the record cannot be followed would be
            // describing a contract it has not checked.
            if !provenanceProblems.isEmpty {
                provenanceNote
            }

            if isFramework {
                shippedNote
                sourcesAndRequirements
            } else if component.statesNoKind {
                noKindNote
                sourcesAndRequirements
                statusLines
                removeOnly
            } else {
                contractEditor
                editor
                statusLines
                actions
                // After the History control, and part of this column rather than the pane: a log
                // that grows downward from here never moves the box or the controls above it.
                ActivityLogView(model: activityLog)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .alert("Remove \(component.name)?", isPresented: $confirmingRemove) {
            Button("Remove", role: .destructive) { remove() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Its directory goes. If another component is built on it, the removal is "
                 + "refused rather than repairing the other component.")
        }
        .sheet(isPresented: $showHistory) {
            ComponentEditHistorySheet(root: project.root, component: component.name)
        }
        // A different component is a different box: clear the words, the chip and the last
        // result rather than carrying one component's answer into another's editor.
        .task(id: component.id) {
            described = ""
            prefilled = false
            chip = ""
            failure = nil
            outcome = nil
            reading = nil
            // A **held** component has nothing to read here: a shipped one has no spec to decide (an
            // edit of it is refused), and one that states no kind has no line to imply a spec from.
            // Both are described from the tree instead — their files and what they require.
            guard !component.isHeldByTheTree else { return }
            await loadChips()
            await loadSpec()
            await prefill()
        }
    }

    // MARK: - What it is

    private var header: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: component.componentIcon)
                .font(.appTitle3)
                .foregroundStyle(theme.accent)
            VStack(alignment: .leading, spacing: 2) {
                Text(component.name)
                    .font(.appTitle3.weight(.semibold))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(component.componentSummary)
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 0)
            if let framework = component.componentFramework {
                Label("shipped", systemImage: "lock")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .help("Part of the library's \(framework) framework: it comes with every "
                          + "library, and neither its code nor its place is yours to change.")
            }
        }
    }

    /// The facts a person checks before writing: where it lives and what it states it is.
    private var details: some View {
        VStack(alignment: .leading, spacing: 4) {
            detailRow("Path", component.path)
            detailRow("Kind", kindLabel)
            if let framework = component.componentFramework {
                detailRow("Framework", framework)
            }
            if let files = component.files, !files.isEmpty {
                detailRow("Files", "\(files.count)")
            }
            // What the **spec** states, beside what the tree states: the device its facts come from,
            // the capabilities it provides, and the documents it was written from. A component that
            // predates the graph has none of them, and its row says so rather than showing blanks.
            if let spec = reading?.spec, spec.hasContract {
                if let device = spec.device {
                    detailRow("Device", device.summary)
                }
                if !spec.provides.isEmpty {
                    detailRow("Provides", spec.provides.joined(separator: ", "))
                }
                if !spec.facts.isEmpty {
                    detailRow("From", spec.facts.map(\.source).joined(separator: ", "))
                }
            }
            if let reading {
                detailRow("Spec", specState(reading))
            }
        }
        .cardStyle(theme: theme)
    }

    /// The spec's own state in one line: implied from the tree, or stored with the decision beside it.
    private func specState(_ reading: ComponentSpecReading) -> String {
        guard reading.stored else {
            return "implied from the tree — the first edit makes it a spec"
        }
        var text = reading.freshness.label
        if let record = reading.record { text += " (\(record.summary))" }
        if let file = reading.file { text += " · \(file)" }
        return text
    }

    /// **Why this component's record cannot be followed, and the one action that can correct it.**
    ///
    /// The sentences are the check's own — the same ones `idf_component_audit` reports and a repair
    /// answers with — so the pane, the row's tooltip and the tool cannot describe one record three ways.
    /// The button is offered rather than a refusal being predicted: whether a correction is computable
    /// is the core's answer (the part's `device-facts` page either ships or it does not), not this
    /// view's guess.
    private var provenanceNote: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Sources", systemImage: "exclamationmark.triangle")
                .font(.appBody.weight(.semibold))
            ForEach(provenanceProblems, id: \.self) { problem in
                Text("· \(problem)")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Text("A repair makes one correction and re-checks the record: it takes the build "
                 + "requirements from the catalogue (sdkconfig lines, the host seam, the host "
                 + "test's include roots), records the part's own `device-facts` document, or "
                 + "re-renders the copy beside the component. The prose, the invariants, the roles "
                 + "and the device are left exactly as they are, and a component with no record at "
                 + "all is refused rather than created.\n\nWrite changes the code — a finding here "
                 + "is cleared by Repair record, not by Write.")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                Button {
                    repair()
                } label: {
                    Label("Repair record", systemImage: "wrench.and.screwdriver")
                }
                .buttonStyle(QuietButtonStyle())
                .disabled(running)
                .help("Correct the record: the catalogue's requirements, the part's own "
                      + "device-facts document, or the copy beside it — refused when the tree and "
                      + "the corpus cannot settle it")
            }
            .font(.appSmall)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    /// The findings the reading carries, empty until it answers — and empty for a record that follows.
    private var provenanceProblems: [String] { reading?.problems ?? [] }

    private func detailRow(_ label: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(label)
                .font(.appMicro.weight(.semibold))
                .foregroundStyle(theme.textTertiary)
                .frame(width: 100, alignment: .leading)
            Text(value)
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .textSelection(.enabled)
            Spacer(minLength: 0)
        }
    }

    private var kindLabel: String {
        switch kind {
        case "driver": return "driver — one device on one bus"
        case "library": return "library — pure code, no bus"
        case "actor": return "actor — a message, its state, and a task of its own"
        case "stage": return "stage — a value pulled, a value pushed"
        default: return "states no kind"
        }
    }

    private var shippedNote: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Shipped with the library", systemImage: "lock")
                .font(.appBody.weight(.semibold))
            Text("This component arrives complete: it is part of the library's framework, so "
                 + "there is nothing here to write and nothing here to remove. Its row stays in "
                 + "the navigator, under Shipped or unstated, because the tree holds it, not "
                 + "because it is yours to change — and this pane is what that row opens onto: "
                 + "where its sources are, and what it is built on.")
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    /// **A component whose own manifest states no kind.**
    ///
    /// `components/<name>/CMakeLists.txt` carries no `set(SPIRE_COMPONENT_KIND …)` line, so both
    /// doors in this pane are shut: the spec is implied *from* that line, and `idf_component_edit`
    /// refuses a component without one — there is nothing to form a request from. A **vendored
    /// wrapper** (`components/lvgl`, whose real sources are the `upstream/` tree beside it) reads
    /// exactly like this, and so does a component written by hand. So the pane says that, rather
    /// than offering a box whose Write could only come back refused.
    private var noKindNote: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("States no kind", systemImage: "questionmark.circle")
                .font(.appBody.weight(.semibold))
            Text("Its own CMakeLists.txt carries no `set(SPIRE_COMPONENT_KIND …)` line, and that "
                 + "line is what a spec is implied from and what an edit is constrained by. A vendored "
                 + "wrapper reads exactly like this — components/lvgl holds an upstream/ tree rather "
                 + "than a contract of its own — and so does a component written by hand. Its files "
                 + "are still in the tree and still built; there is just nothing here to describe "
                 + "or write. The navigator lists it under Shipped or unstated for that reason, and "
                 + "this pane is what the row opens onto: its files and what it requires, rather "
                 + "than a contract it does not have.")
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .textSelection(.enabled)
            Text("Remove still works: it takes the directory, and refuses when another component "
                 + "is built on it.")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    // MARK: - What it is built from

    /// How many of a held component's files the card lists before it says how many are left.
    ///
    /// `components/lvgl` is a wrapper over a vendored `upstream/` tree, and a card that listed every
    /// file under it would be a file browser wearing a description's heading — the count in `Files`
    /// above already says how much there is. This many is enough to see what the component is made of.
    private var sourceLimit: Int { 12 }

    /// The files the analyzer lists for it, in its order.
    private var heldFiles: [FileEntry] { component.files ?? [] }

    /// **What a held component still has to show**: where its sources are, and what it requires.
    ///
    /// Both are read rather than guessed: the files are the analyzer's, and the requirements are the
    /// `REQUIRES`/`PRIV_REQUIRES` of the component's own `CMakeLists.txt` (the core reads them beside
    /// `componentKind`). They are the facts a reader can check on a component this library does not
    /// own — a shipped one was never written here, and a kind-less one has no contract — and they are
    /// all this pane claims about it.
    private var sourcesAndRequirements: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("Sources")
                if heldFiles.isEmpty {
                    Text("The analyzer lists no files for it.")
                        .font(.appSmall)
                        .foregroundStyle(theme.textTertiary)
                } else {
                    ForEach(Array(heldFiles.prefix(sourceLimit))) { file in
                        HStack(alignment: .firstTextBaseline, spacing: 6) {
                            Image(systemName: "doc.text")
                                .font(.appMicro)
                                .foregroundStyle(theme.textTertiary)
                            Text(file.path)
                                .font(.appSmall)
                                .foregroundStyle(theme.textSecondary)
                                .textSelection(.enabled)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            Spacer(minLength: 0)
                            if !file.language.isEmpty {
                                Text(file.language)
                                    .font(.appMicro)
                                    .foregroundStyle(theme.textTertiary)
                            }
                        }
                    }
                    if heldFiles.count > sourceLimit {
                        Text("… and \(heldFiles.count - sourceLimit) more")
                            .font(.appMicro)
                            .foregroundStyle(theme.textTertiary)
                    }
                }
            }

            Divider().overlay(theme.divider)

            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("Dependencies")
                if heldRequirements.isEmpty {
                    Text("Its CMakeLists.txt names no REQUIRES, so it is built on nothing else in "
                         + "the tree.")
                        .font(.appSmall)
                        .foregroundStyle(theme.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    Text(heldRequirements.joined(separator: ", "))
                        .font(.appSmall)
                        .foregroundStyle(theme.textSecondary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    /// The components its manifest requires, in the order it names them.
    private var heldRequirements: [String] {
        (component.dependencies ?? []).map(\.name).filter { !$0.isEmpty }
    }

    // MARK: - The record's own words

    /// **The contract**, above the box that changes the code: what the component should become, what
    /// it must always hold, the capabilities it provides and the device its facts come from.
    ///
    /// It sits above the box because it is what the box starts from — the prose here is the fill
    /// instruction's first draft — and because a person who finds it wrong should be able to correct
    /// it without asking a model to change a contract a fill only reads. A held component gets no card:
    /// a shipped one's record is the template's, and one that states no kind has no contract to state.
    private var contractEditor: some View {
        ComponentContractEditor(
            root: project.root,
            component: component.name,
            kind: kind,
            reading: reading
        ) { line in
            // The answer is the pane's status line, and the record it describes has moved: re-read it
            // rather than patching the fields by hand, so the details above and the graph agree.
            outcome = line
            Task { @MainActor in await loadSpec() }
        }
        // A different component is a different record: the open fields and their words go with it.
        .id(component.id)
    }

    // MARK: - The box

    private var editor: some View {
        VStack(alignment: .leading, spacing: 8) {
            SectionHeading("Verify against")
            Picker("", selection: $chip) {
                Text("Host only").tag("")
                ForEach(chips) { Text($0.name).tag($0.id) }
            }
            .labelsHidden()
            .disabled(running)
            .help("The host test always runs. Naming a chip adds its build as a second gate — "
                  + "the one that checks the code against the real IDF driver.")
            Text(chip.isEmpty
                 ? "The component's host test is the gate that always runs: no board, no chip, "
                   + "no IDF. Naming a chip here builds for it as well."
                 : "Adds the \(chip) build as a second gate. It catches what a host test cannot "
                   + "— a wrong REQUIRES, a link error against the IDF driver.")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)

            Divider().overlay(theme.divider)

            SectionHeading(boxHeading)
            TextEditor(text: $described)
                .font(.appBody.monospaced())
                .frame(height: 170)
                .scrollContentBackground(.hidden)
                .fieldWell()
                .disabled(running)
            Text(descriptionHint)
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    /// What the box is for, in this component's terms.
    private var boxHeading: String {
        switch kind {
        case "stage": return "What this stage should do"
        case "actor": return "What this actor should do"
        case "driver": return "What the device is"
        default: return "What this component should do"
        }
    }

    /// What the box is asking for, which is not the same question for every component — and
    /// what an empty one means. A driver's answer comes off a datasheet; a library's comes from
    /// the caller's head; a unit's is the part the design cannot supply on its own.
    private var descriptionHint: String {
        if described.isEmpty {
            switch kind {
            case "driver":
                return "Command words, register addresses, reply lengths, checksums, byte order "
                     + "— the things that come off a datasheet. Left empty, nothing is invented: "
                     + "the stub keeps its TODOs."
            case "actor", "stage":
                return "What this unit does with what it receives or pulls — the part the design "
                     + "cannot supply. Left empty, nothing is invented: the component keeps its "
                     + "TODOs and the design's structure is unchanged."
            default:
                return "What it computes, with what inputs and outputs, and the cases where it "
                     + "must refuse — the part no code can supply. Left empty, nothing is "
                     + "invented: the stub keeps its TODOs."
            }
        }
        if prefilled {
            return "Prefilled from the spec's own words for this component — what it was last "
                 + "asked to be. Edit them freely: what is written is built from this box."
        }
        if isUnit {
            return "Written from this alone, and from the design the application carries: no "
                 + "algorithm, no constant and no peer you were not given is assumed."
        }
        return "Written from this alone: no algorithm, unit or constant you did not give is assumed."
    }

    // MARK: - Acting

    /// What the last action said: the refusal, the result, then a run still going — in the order a
    /// reader needs them. Shared by the box and by a component with no kind, because a **removal**
    /// reports through the same three and must not lose its refusal just because there is no editor.
    @ViewBuilder
    private var statusLines: some View {
        if let failure {
            Text(failure)
                .font(.appSmall)
                .foregroundStyle(.red)
                .textSelection(.enabled)
                .lineLimit(12)
        }
        if let outcome {
            Text(outcome)
                .font(.appMicro)
                .foregroundStyle(theme.textSecondary)
                .textSelection(.enabled)
                .lineLimit(20)
        }
        if running {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(step).font(.appSmall).foregroundStyle(theme.textSecondary)
            }
        }
    }

    /// The one action left when there is no kind: the **directory**. Whether anything is built on it
    /// is not this view's call — removal reads the remaining components' `REQUIRES` and refuses
    /// rather than editing them, so the button is offered and the core answers.
    private var removeOnly: some View {
        HStack(spacing: 8) {
            Spacer(minLength: 0)
            Button(role: .destructive) {
                confirmingRemove = true
            } label: {
                Label("Remove", systemImage: "trash")
            }
            .buttonStyle(QuietButtonStyle())
            .foregroundStyle(.red)
            .disabled(running)
            .help("Remove components/\(component.name) — refused when another component is built on it")
        }
        .font(.appSmall)
    }

    private var actions: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                write()
            } label: {
                Label("Write", systemImage: "wand.and.stars")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(PrimaryButtonStyle(theme: theme))
            .disabled(running)
            .help("Write this component's code from the box and the tree; kept only if its "
                  + "host test still compiles and passes")

            HStack(spacing: 8) {
                Button {
                    showHistory = true
                } label: {
                    Label("History", systemImage: "clock.arrow.circlepath")
                }
                .buttonStyle(QuietButtonStyle())
                .disabled(running)
                .help("Recorded edits for this component")

                Spacer(minLength: 0)

                Button(role: .destructive) {
                    confirmingRemove = true
                } label: {
                    Label("Remove", systemImage: "trash")
                }
                .buttonStyle(QuietButtonStyle())
                .foregroundStyle(.red)
                .disabled(running)
                .help("Remove this component")
            }
            .font(.appSmall)
        }
    }

    /// The chips the registry knows — the same source the component sheet and the build leg
    /// read. An empty list leaves the picker on "Host only", which is still a truthful answer:
    /// the host test runs whatever is named here.
    private func loadChips() async {
        guard chips.isEmpty else { return }
        chips = await bridge.fetchPlatforms()
            .filter { $0.os == "esp-idf" && $0.kind == "chip" }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Read what the component **is**, before the box is offered: the spec's prose, its device, the
    /// capabilities it provides and the record behind it. A **read**, not a write — a component that
    /// predates the graph comes back implied from its tree, and its first edit is what decides it.
    private func loadSpec() async {
        let (found, error) = await bridge.fetchComponentSpec(
            root: project.root, name: component.name
        )
        if let error {
            failure = error
            return
        }
        reading = found
    }

    /// **Start the box from the spec's own words for this component.**
    ///
    /// The spec is the source of truth: what a component was last asked to become is where the next
    /// edit begins, and a person should not have to retype it. A unit whose spec has no prose yet
    /// (backfilled from its tree, never filled) falls back to the design the application carries — the
    /// one place a sentence about a unit still lives — rather than opening empty.
    ///
    /// It fills only an **empty** box, checked again after the read: a person who has begun typing
    /// before the answer arrives keeps what they wrote.
    private func prefill() async {
        guard described.isEmpty else { return }
        if let text = reading?.spec?.description,
           !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            guard described.isEmpty else { return }
            described = text
            prefilled = true
            return
        }
        guard isUnit else { return }
        let found = await bridge.fetchApplicationDesign(root: project.root)
        guard described.isEmpty,
              let matched = found.design?.composition.first(where: {
                  $0.matches(componentName: component.name)
              }),
              let text = matched.prefillText
        else { return }
        described = text
        prefilled = true
    }

    /// **Write or change the component's code.** The box is the instruction; the tree is the
    /// rest. The change is kept only if the host test still compiles and passes, and restored
    /// byte-for-byte otherwise — which is a *result*, not a failure of the tool.
    private func write() {
        running = true
        failure = nil
        outcome = nil
        step = chip.isEmpty
            ? "Writing \(kindWord), then its host test…"
            : "Writing \(kindWord), then its host test and the \(chip) build…"
        Task {
            let (result, error) = await bridge.idfComponentEdit(
                root: project.root,
                name: component.name,
                instruction: described,
                platform: chip.isEmpty ? nil : chip
            )
            await MainActor.run {
                running = false
                step = ""
                if let error {
                    failure = error
                    return
                }
                let kept = (result?["success"] as? Bool) ?? false
                let summary = (result?["output"] as? String) ?? ""
                let chipBuild = (result?["chip_build"] as? String) ?? ""
                if kept {
                    let asked = described.trimmingCharacters(in: .whitespacesAndNewlines)
                    var wrote = "Wrote \(component.name).\n\(summary)\n\(chipBuild)"
                    // What the fill had to **drop** to record its own decision, and whether it managed
                    // to. Both are the record's facts rather than the code's, and neither used to be
                    // visible here: a run could keep its code, lose its spec, and read as a success.
                    let dropped = (result?["spec_dropped_facts"] as? [String]) ?? []
                    if !dropped.isEmpty {
                        wrote += "\n\nThe record cited documents this component cannot follow; they "
                            + "were dropped:\n" + dropped.joined(separator: "\n")
                    }
                    if let recorded = result?["spec_recorded"] as? Bool, !recorded {
                        let reason = (result?["spec_error"] as? String) ?? "the store did not answer"
                        wrote += "\n\nThe code was kept, but its record was not written: \(reason)"
                    }
                    outcome = asked.isEmpty ? wrote : "You asked:\n\(asked)\n\n\(wrote)"
                    Task { await bridge.fetchProjectAnalysis() }
                    // The spec is now the run's: what was asked is its prose, and the documents it
                    // was written from are its facts. Re-read rather than patching it by hand, so the
                    // pane and the graph cannot disagree about what was decided.
                    Task { @MainActor in await loadSpec() }
                } else {
                    failure = "The change was not kept.\n\(summary)\n\(chipBuild)"
                }
            }
        }
    }

    /// **Correct the record**, deterministically: the part's own `device-facts` document and nothing
    /// beside it. A repair never mints a spec for a component that has none, so a refusal here is an
    /// *answer* — the corpus ships no page of that part's own — rather than a failure of the pane.
    private func repair() {
        running = true
        failure = nil
        outcome = nil
        step = "Correcting \(component.name)'s record…"
        Task {
            let (result, error) = await bridge.idfComponentRepair(
                root: project.root, name: component.name
            )
            await MainActor.run {
                running = false
                step = ""
                if let error {
                    failure = error
                    return
                }
                let repaired = (result?["repaired"] as? Int) ?? 0
                let refused = (result?["refused"] as? Int) ?? 0
                let clean = (result?["clean"] as? Int) ?? 0
                let answer = (result?["components"] as? [[String: Any]])?.first
                if repaired > 0 {
                    let facts = (answer?["facts"] as? [[String: Any]])?
                        .compactMap { $0["source"] as? String } ?? []
                    outcome = "Corrected \(component.name): "
                        + (facts.isEmpty ? "the record now follows" : facts.joined(separator: ", "))
                } else if refused > 0 {
                    let reason = (answer?["reason"] as? String)
                        ?? "it cannot be corrected from what the tree and the corpus hold"
                    outcome = "Left exactly as it was: \(reason)"
                } else if clean > 0 {
                    outcome = "Nothing to correct: the record already follows."
                } else {
                    outcome = (result?["output"] as? String) ?? "The repair answered nothing."
                }
                // The record moved (or was refused), so the pane re-reads it: the findings, the
                // freshness and the copy beside the component are one answer, and patching two of the
                // three by hand is how a pane and a graph start disagreeing.
                Task { @MainActor in await loadSpec() }
                Task { await bridge.fetchProjectAnalysis() }
            }
        }
    }

    /// **Remove the component.** Its directory goes; the selection goes with it, so the right
    /// pane returns to the project's own actions rather than showing a component that is no
    /// longer in the tree.
    private func remove() {
        running = true
        failure = nil
        outcome = nil
        step = "Removing components/\(component.name)…"
        Task {
            let (_, error) = await bridge.idfRemoveComponent(
                root: project.root, name: component.name
            )
            await MainActor.run {
                running = false
                step = ""
                if let error {
                    failure = error
                    return
                }
                bridge.selectedBuildTarget = nil
                bridge.selectSubproject(nil)
                Task { await bridge.fetchProjectAnalysis() }
            }
        }
    }

    /// The kind in the progress line's terms.
    private var kindWord: String {
        switch kind {
        case "stage": return "the stage"
        case "actor": return "the actor"
        case "driver": return "the protocol"
        default: return "the code"
        }
    }
}
