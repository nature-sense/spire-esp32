import SwiftUI
import AppKit

/// The component library, **read-only**.
///
/// This is the library as it stands: what each component states it is, how much of its contract
/// exists, and what the last edit run decided. The list's read is `project/componentStatus` — one
/// read for the whole list — and the selected component's own contents come from
/// `project/componentSpec`, the same graph read the Project workspace makes, so the pane shows what
/// the library decided rather than what a file on disk happens to say. Neither read stores
/// anything, so drawing this screen cannot decide a contract nobody asked for.
///
/// It lists the components in the same two groups the Project workspace draws — the library's own
/// work, and the parts the tree merely **holds** (shipped with the framework, or stating no kind) —
/// because one library read in two places should not look like two different libraries. A held
/// component is still selectable: its pane describes it instead of reporting a contract, which is the
/// honest answer for something nobody can write.
///
/// It is deliberately not a browser of the library's files. Editing the library is the Project
/// workspace's work — the same single live project, opened on the library root — and the button in
/// the header is the one honest way to say so. A viewer that could also edit would be a second
/// project pipeline wearing a viewer's name.
struct LibraryViewer: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    @State private var statuses: [ComponentStatus] = []
    @State private var selectedName: String?
    @State private var loading = true
    @State private var opening = false

    /// The selected component's spec, read from the graph by `project/componentSpec` — not from its
    /// `SPIRE.component.yaml`, which is only that answer rendered to a file. One read per selection,
    /// beside the one `project/componentStatus` read that fills the list.
    @State private var reading: ComponentSpecReading?
    @State private var specError: String?
    @State private var loadingSpec = false

    private var root: String { SpireCorePaths.libraryRoot }
    private var exists: Bool { FileManager.default.fileExists(atPath: root) }
    private var selected: ComponentStatus? {
        statuses.first { $0.name == selectedName }
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider().overlay(theme.divider)
            paneContent
        }
        .background(theme.background)
        // Re-read on first appear **and** whenever a chat turn creates a component
        // (`componentStatusTick`). The library is read-only here, but the assistant can still grow
        // it from the **Add component…** sheet, and the new row appearing is that create's success
        // signal — without re-reading, the screen would keep describing the library it read first.
        .task(id: bridge.componentStatusTick) { await reload() }
        // The list's read and the detail's read answer different questions, so they are separate
        // asks: the list says how settled each component is, and this one says what it is.
        .task(id: selectedName) { await loadSpec() }
    }

    // MARK: - Header

    /// The screen's own name and the path it reads, plus the one action a read-only view can honestly
    /// offer — hand the library to the Project workspace, the only place it can be edited.
    private var header: some View {
        FoundationHeader(FoundationSection.library.rawValue,
                         subtitle: exists ? root : "not found at \(root)",
                         subtitleIsSelectable: true) {
            if loading {
                ProgressView().controlSize(.small)
            }

            Button {
                Task { await openInProject() }
            } label: {
                Label("Open in Project", systemImage: "arrow.up.forward.app")
            }
            .buttonStyle(SecondaryButtonStyle(theme: theme))
            .disabled(!exists || opening)
            .help("Open the library as the live project, where its components can be built and edited.")
        }
    }

    /// Open the library as the live project. This is the same flow the icon rail used to run — the
    /// bridge remembers one live project, so the library replaces whatever is open, and Recent
    /// Projects is the way back. `openProject` also moves the window to the Project world.
    private func openInProject() async {
        guard exists, !opening else { return }
        opening = true
        defer { opening = false }
        await bridge.openProject(root: root)
    }

    // MARK: - Body

    @ViewBuilder
    private var paneContent: some View {
        if !exists {
            ContentUnavailableView(
                "Library not found",
                systemImage: "shippingbox",
                description: Text("The embedded component library is not at \(root).")
            )
        } else if loading {
            ProgressView("Reading the library…")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if statuses.isEmpty {
            ContentUnavailableView(
                "No components",
                systemImage: "shippingbox",
                description: Text("The library at \(root) has no components the analyzer can see.")
            )
        } else {
            HStack(spacing: 0) {
                componentList
                Divider().overlay(theme.divider)
                detailPane
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    // MARK: - Component list

    /// The components this library grows — a stated kind that is nobody's shipped code. These are the
    /// ones with a contract to report, and the ones a selection lands on.
    private var ownStatuses: [ComponentStatus] { statuses.filter { !$0.isHeldByTheTree } }

    /// The components the tree **holds**: shipped with the framework, or stating no kind of their own.
    ///
    /// Held in one list with the library's own, they read as one list of things to work on; apart, each
    /// list says what it is. Same words as the Project navigator, because it is the same division.
    private var heldStatuses: [ComponentStatus] { statuses.filter { $0.isHeldByTheTree } }

    private var componentList: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: ControlMetrics.spacing) {
                VStack(alignment: .leading, spacing: 2) {
                    heading("Components", count: ownStatuses.count)
                    if !ownStatuses.isEmpty {
                        ComponentStatusLegend()
                            .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
                    }
                }
                ForEach(ownStatuses) { status in
                    row(status)
                }

                if !heldStatuses.isEmpty {
                    heading("Shipped or unstated", count: heldStatuses.count)
                        .padding(.top, ControlMetrics.spacing)
                    Text(heldCaption)
                        .font(.appMicro)
                        .foregroundStyle(theme.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
                    ForEach(heldStatuses) { status in
                        row(status)
                    }
                }
            }
            .padding(ControlMetrics.spacing)
        }
        .frame(width: 340)
        .background(theme.surface)
    }

    /// A group's heading and its count: the first is how many things this library adds, the second how
    /// many the tree holds — two answers that would stop being true if they shared one number.
    ///
    /// The heading is `SectionHeading` and the count is a `Pill`, the same pair the Boards pane
    /// sections its list with.
    private func heading(_ title: String, count: Int) -> some View {
        HStack(spacing: 8) {
            SectionHeading(title)
            Spacer(minLength: 0)
            Pill("\(count)")
        }
        .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
        .padding(.top, 2)
    }

    /// What the second group is, in one line. It opens with the Project navigator's own sentence, so the
    /// two lists cannot drift into two vocabularies; it closes with what *this* pane offers, because
    /// Foundation describes a held component rather than listing its sources.
    private var heldCaption: String {
        "Part of the library's framework, or a component whose own CMakeLists.txt states no kind. "
        + "Neither is yours to change; open one here to see what it is."
    }

    /// One component, read the way the navigator reads one: its name, what it says it is, and the
    /// two dots for its contract and its last edit. The sentences behind the dots are the tooltips —
    /// a row is a place to glance at.
    private func row(_ status: ComponentStatus) -> some View {
        let active = status.name == selectedName
        return Button {
            selectedName = status.name
        } label: {
            HStack(spacing: 8) {
                Image(systemName: icon(for: status.kind))
                    .font(.appSmall)
                    .foregroundStyle(theme.accent)
                    .frame(width: 18)
                VStack(alignment: .leading, spacing: 1) {
                    Text(status.name)
                        .font(.appBody.weight(.semibold))
                        .foregroundStyle(theme.textPrimary)
                    Text(summary(for: status))
                        .font(.appMicro)
                        .foregroundStyle(theme.textTertiary)
                        .lineLimit(2)
                }
                Spacer(minLength: 0)
                HStack(spacing: 3) {
                    Image(systemName: status.specSymbol)
                        .foregroundStyle(status.specColor(theme))
                        .help(status.specRowSummary)
                    Image(systemName: status.gateSymbol)
                        .foregroundStyle(status.gateColor(theme))
                        .help(status.gateSummary)
                    if let provenance = status.provenanceSymbol {
                        Image(systemName: provenance)
                            .foregroundStyle(.orange)
                            .help(status.provenanceSummary)
                    }
                }
                .font(.appSize(8))
                .accessibilityElement(children: .combine)
                .accessibilityLabel(status.rowAccessibilityLabel)
            }
            .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
            .padding(.vertical, ControlMetrics.rowVerticalPadding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .rowStyle(selected: active, theme: theme)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Detail

    @ViewBuilder
    private var detailPane: some View {
        if let selected {
            ScrollView {
                VStack(alignment: .leading, spacing: ControlMetrics.cardSpacing) {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 8) {
                            Image(systemName: icon(for: selected.kind))
                                .font(.appTitle3)
                                .foregroundStyle(theme.accent)
                            Text(selected.name)
                                .font(.appTitle3.weight(.semibold))
                                .lineLimit(1)
                                .truncationMode(.middle)
                            if let kind = selected.kind {
                                Pill(kind)
                            }
                            if let framework = selected.framework {
                                Label("shipped", systemImage: "lock")
                                    .font(.appMicro)
                                    .foregroundStyle(theme.textTertiary)
                                    .help("Part of the library's \(framework) framework: it comes with "
                                          + "every library, and neither its code nor its place is yours "
                                          + "to change.")
                            }
                        }
                        Text(summary(for: selected))
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                    }

                    overview

                    // A component the library owns is measured by its spec and its last run. One
                    // the tree merely holds has neither to report: a shipped component was never
                    // written here, and one that states no kind has nothing to imply a spec from — so
                    // the pane says what it is instead of drawing two dots with no answer behind them.
                    if let note = selected.heldSummary {
                        Text(note)
                            .font(.appBody)
                            .foregroundStyle(theme.textSecondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .cardStyle(theme: theme)
                    } else {
                        fact("Spec",
                             selected.specSummary,
                             symbol: selected.specSymbol,
                             color: selected.specColor(theme))
                        fact("Last edit",
                             selected.gateSummary,
                             symbol: selected.gateSymbol,
                             color: selected.gateColor(theme))
                    }

                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "lock")
                        Text("Read-only. Open the library in the Project workspace to change a component.")
                    }
                    .font(.appSmall)
                    .foregroundStyle(theme.textTertiary)
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        } else {
            ContentUnavailableView(
                "Select a component",
                systemImage: "shippingbox",
                description: Text("Its spec, and how settled it is, are shown here.")
            )
        }
    }

    /// **What the selected component is**, first in the pane.
    ///
    /// These are the contents of its `SPIRE.component.yaml` — the prose, the device its facts are
    /// looked up by, the capabilities it provides, what it promises to hold, and the corpus documents
    /// behind it — read through `project/componentSpec`, which answers from the graph rather than from
    /// the file. It leads because it is the overview: a reader can tell in one glance whether this is
    /// the component they meant, and the two facts below then say how settled that description is.
    ///
    /// A spec that says nothing beyond the least the tree states gets **no card**: the Contract fact
    /// below (or, for a component the tree holds, the paragraph saying what it is) already says why there
    /// is nothing to overview, and an empty card would only repeat it.
    @ViewBuilder
    private var overview: some View {
        if let spec = reading?.spec, spec.hasContract {
            VStack(alignment: .leading, spacing: 8) {
                SectionHeading("What it is")
                if !spec.description.isEmpty {
                    Text(spec.description)
                        .font(.appBody)
                        .foregroundStyle(theme.textPrimary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                VStack(alignment: .leading, spacing: 4) {
                    if let device = spec.device {
                        specRow("Device", device.summary)
                    }
                    if !spec.provides.isEmpty {
                        specRow("Provides", spec.provides.joined(separator: ", "))
                    }
                    if !spec.invariants.isEmpty {
                        invariantsRows(spec.invariants)
                    }
                    if !spec.facts.isEmpty {
                        specRow("From", spec.facts.map(\.source).joined(separator: ", "))
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .cardStyle(theme: theme)
        } else if loadingSpec {
            HStack(spacing: 6) {
                ProgressView().controlSize(.small)
                Text("Reading its spec…")
                    .font(.appSmall)
                    .foregroundStyle(theme.textTertiary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .cardStyle(theme: theme)
        } else if let specError {
            Text("Its spec could not be read: \(specError)")
                .font(.appSmall)
                .foregroundStyle(.red)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .cardStyle(theme: theme)
        }
    }

    /// One line of the reading: a short label and the spec's answer, wrapping rather than clipping.
    private func specRow(_ label: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(label)
                .font(.appMicro.weight(.semibold))
                .foregroundStyle(theme.textTertiary)
                .frame(width: 100, alignment: .leading)
            Text(value)
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
    }

    /// The spec's promises, one per line: they are sentences, and a comma-joined paragraph would hide
    /// where one ends and the next begins.
    private func invariantsRows(_ invariants: [String]) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text("Invariants")
                .font(.appMicro.weight(.semibold))
                .foregroundStyle(theme.textTertiary)
                .frame(width: 100, alignment: .leading)
            VStack(alignment: .leading, spacing: 2) {
                ForEach(invariants, id: \.self) { line in
                    HStack(alignment: .firstTextBaseline, spacing: 5) {
                        Text("•")
                            .font(.appMicro)
                            .foregroundStyle(theme.textTertiary)
                        Text(line)
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            Spacer(minLength: 0)
        }
    }

    /// One settled fact about the component: its contract, or its last edit. A card, like the
    /// overview above it — the detail pane is a column of cards in every Foundation pane.
    private func fact(_ title: String, _ text: String,
                      symbol: String, color: Color) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 5) {
                Image(systemName: symbol)
                    .foregroundStyle(color)
                Text(title)
                    .font(.appSmall.weight(.semibold))
                    .foregroundStyle(theme.textSecondary)
            }
            Text(text)
                .font(.appBody)
                .foregroundStyle(theme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    // MARK: - Reading

    private func reload() async {
        loading = true
        statuses = await bridge.fetchComponentStatuses(root: root)
        // Keep the selection across a refresh when the component is still there; otherwise land on
        // the first **own** component, so the detail pane opens on what this library adds rather than
        // on whichever held component happens to sort first (`actors`).
        if !statuses.contains(where: { $0.name == selectedName }) {
            selectedName = ownStatuses.first?.name ?? statuses.first?.name
        }
        loading = false
    }

    /// **Read what the selected component is** — its spec, from the graph.
    ///
    /// `project/componentSpec` answers from the library's own graph, the same read the Project
    /// workspace makes, so the Foundation viewer shows what the library decided rather than what a
    /// file on disk happens to say. The read stores nothing: opening a component here cannot decide
    /// a contract nobody asked for.
    ///
    /// One read per *selection*, not per row — the list's `project/componentStatus` already carries
    /// the two dots for every component, and this only fills the pane for the one being read.
    private func loadSpec() async {
        reading = nil
        specError = nil
        guard let name = selectedName else {
            loadingSpec = false
            return
        }
        loadingSpec = true
        let (found, error) = await bridge.fetchComponentSpec(root: root, name: name)
        // A different component selected while this answer was on its way: keep that one's words,
        // not this one's.
        guard selectedName == name else { return }
        loadingSpec = false
        if let error {
            specError = error
            return
        }
        reading = found
    }

    // MARK: - Vocabulary

    /// What a component reads as in one line — and, for a shipped one, that it is not this library's
    /// own work. The framework is named because "a library: pure code, no bus" would read as one of
    /// ours when `actors` is the framework every library carries.
    private func summary(for status: ComponentStatus) -> String {
        if let framework = status.framework {
            return "the \(framework) framework · shipped with the library"
        }
        return kindLabel(status.kind)
    }

    /// The icon a component reads as — the same structures the navigator uses.
    private func icon(for kind: String?) -> String {
        switch kind {
        case "library": return "function"
        case "actor":   return "person.2"
        case "stage":   return "arrow.left.arrow.right"
        case "driver":  return "shippingbox"
        default:        return "square.stack.3d.up"
        }
    }

    /// What the component says it is — and, for a silent manifest, that it states nothing, which is
    /// a fact too.
    private func kindLabel(_ kind: String?) -> String {
        switch kind {
        case "driver":  return "a driver: one device, one bus"
        case "library": return "a library: pure code, no bus"
        case "actor":   return "an actor: a message, its state, and a task of its own"
        case "stage":   return "a stage: what it pulls, what it pushes, and the code between"
        default:        return "states no kind"
        }
    }
}
