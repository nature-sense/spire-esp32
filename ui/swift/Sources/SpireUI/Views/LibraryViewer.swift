import SwiftUI
import AppKit

/// The component library, **read-only**.
///
/// This is the library as it stands: what each component states it is, how much of its contract
/// exists, and what the last edit run decided. The read is `project/componentStatus` — one read for
/// the whole list, and it stores nothing, so drawing this screen cannot decide a contract nobody
/// asked for.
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
        .task { await reload() }
    }

    // MARK: - Header

    private var header: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Component Library")
                    .font(.headline)
                Text(exists ? root : "not found at \(root)")
                    .font(.caption2)
                    .foregroundStyle(theme.textTertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }

            Spacer(minLength: 0)

            if loading {
                ProgressView().controlSize(.small)
            }

            Button {
                Task { await openInProject() }
            } label: {
                Label("Open in Project", systemImage: "arrow.up.forward.app")
            }
            .disabled(!exists || opening)
            .help("Open the library as the live project, where its components can be built and edited.")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(theme.surface)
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

    private var componentList: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 2) {
                ForEach(statuses) { status in
                    row(status)
                }
            }
            .padding(8)
        }
        .frame(width: 300)
        .background(theme.surface)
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
                    .font(.caption)
                    .foregroundStyle(theme.accent)
                    .frame(width: 16)
                VStack(alignment: .leading, spacing: 1) {
                    Text(status.name)
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(theme.textPrimary)
                    Text(kindLabel(status.kind))
                        .font(.caption2)
                        .foregroundStyle(theme.textTertiary)
                        .lineLimit(2)
                }
                Spacer(minLength: 0)
                HStack(spacing: 3) {
                    Image(systemName: status.specSymbol)
                        .foregroundStyle(status.specColor(theme))
                        .help(status.specSummary)
                    Image(systemName: status.gateSymbol)
                        .foregroundStyle(status.gateColor(theme))
                        .help(status.gateSummary)
                }
                .font(.system(size: 8))
                .accessibilityElement(children: .combine)
                .accessibilityLabel("\(status.specSummary) \(status.gateSummary)")
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 8)
                    .fill(active ? theme.accentBackground : theme.surface)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(active ? theme.accent : theme.border, lineWidth: 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Detail

    @ViewBuilder
    private var detailPane: some View {
        if let selected {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 8) {
                            Image(systemName: icon(for: selected.kind))
                                .font(.title3)
                                .foregroundStyle(theme.accent)
                            Text(selected.name)
                                .font(.title3.weight(.semibold))
                                .lineLimit(1)
                                .truncationMode(.middle)
                            if let kind = selected.kind {
                                Text(kind)
                                    .font(.caption)
                                    .foregroundStyle(theme.textSecondary)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Capsule().fill(theme.buttonBackground))
                            }
                        }
                        Text(kindLabel(selected.kind))
                            .font(.caption)
                            .foregroundStyle(theme.textSecondary)
                    }

                    fact("Contract",
                         selected.specSummary,
                         symbol: selected.specSymbol,
                         color: selected.specColor(theme))
                    fact("Last edit",
                         selected.gateSummary,
                         symbol: selected.gateSymbol,
                         color: selected.gateColor(theme))

                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "lock")
                        Text("Read-only. Open the library in the Project workspace to change a component.")
                    }
                    .font(.caption)
                    .foregroundStyle(theme.textTertiary)
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        } else {
            ContentUnavailableView(
                "Select a component",
                systemImage: "shippingbox",
                description: Text("Its contract and its last edit are shown here.")
            )
        }
    }

    private func fact(_ title: String, _ text: String,
                      symbol: String, color: Color) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 5) {
                Image(systemName: symbol)
                    .foregroundStyle(color)
                Text(title)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.textSecondary)
            }
            Text(text)
                .font(.callout)
                .foregroundStyle(theme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    // MARK: - Reading

    private func reload() async {
        loading = true
        statuses = await bridge.fetchComponentStatuses(root: root)
        // Keep the selection across a refresh when the component is still there; otherwise land on
        // the first row, so the detail pane is never empty for no reason.
        if !statuses.contains(where: { $0.name == selectedName }) {
            selectedName = statuses.first?.name
        }
        loading = false
    }

    // MARK: - Vocabulary

    /// The icon a component reads as — the same shapes the navigator uses.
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
