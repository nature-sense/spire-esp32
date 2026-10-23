import SwiftUI
import AppKit

/// The **configuration** screen: every board — or every chip — the graph holds, and every fact
/// declared about it: identity, wiring, capabilities, companions, build facts, device, hints.
///
/// Boards and chips are **two screens, not two headings**: a board names the silicon it carries and
/// a chip is what is left, so "what may I build for" and "what silicon do I have" are asked apart.
/// The view is the same for both; `section` is what it lists.
///
/// The source is the **graph** (`platforms/config`), not the registry YAML. The files are only the
/// seed; the graph is what a build resolves against, and a screen reading the seed could disagree
/// with it.
struct ConfigurationViewerView: View {
    /// The screen this is: `.boards` lists boards, `.chips` lists chips.
    let section: FoundationSection

    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme
    @State private var platforms: [Platform] = []
    @State private var selected: String?
    @State private var search = ""
    @State private var loading = true

    /// The one kind this screen lists. Derived from the section, so the header, the list and the
    /// empty state can never disagree about which screen they are.
    private var kind: PlatformKind { section == .boards ? .board : .chip }

    var body: some View {
        VStack(spacing: 0) {
            FoundationHeader(section.rawValue, subtitle: section.summary) {
                HelpButton(topic: section == .boards ? HelpContent.boardsOverview
                                                    : HelpContent.chipsOverview,
                           tooltip: "How to read this screen")
            }
            Divider().overlay(theme.divider)
            HStack(spacing: 0) {
                sidebar
                Divider().overlay(theme.divider)
                detailPane
            }
        }
        .task { await reload() }
    }

    private func reload() async {
        loading = true
        platforms = await bridge.fetchPlatformConfigs()
        // The first *listed* entry, not the first payload entry: the payload holds both kinds, and
        // landing the Chips screen on a board would select nothing in its own list.
        if selected == nil || !platforms.contains(where: { $0.id == selected }) {
            selected = platforms.first { $0.resolvedKind == kind }?.id
        }
        loading = false
    }

    // MARK: - Master

    private var sidebar: some View {
        VStack(spacing: 0) {
            SearchField("Filter", text: $search)
                .padding(8)
            Divider().overlay(theme.divider)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: ControlMetrics.spacing) {
                    ForEach(items) { platformRow($0) }
                }
                .padding(8)
            }
        }
        .frame(width: 275)
        .background(theme.surface)
    }

    /// This screen's entries, in payload order, filtered by the search field.
    ///
    /// The kind comes from `resolvedKind` — the core's own rule — rather than the sent `kind`
    /// string, so an entry can never appear on one screen and be *described* as the other.
    private var items: [Platform] {
        platforms.filter { p in
            p.resolvedKind == kind
                && (search.isEmpty
                    || p.name.localizedCaseInsensitiveContains(search)
                    || p.id.localizedCaseInsensitiveContains(search)
                    || (p.chip?.localizedCaseInsensitiveContains(search) ?? false))
        }
    }

    /// One board or chip.
    ///
    /// The row is the app's selectable row (`rowStyle`) rather than a native `List` row, so a
    /// selection here reads exactly like a selection in the library pane: accent fill, accent
    /// stroke, one radius.
    private func platformRow(_ p: Platform) -> some View {
        let active = selected == p.id
        return Button { selected = p.id } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(p.name)
                    .font(.appBody.weight(.medium))
                    .foregroundStyle(active ? theme.accent : theme.textPrimary)
                Text("\(p.id) · \(p.os)" + (p.chip.map { " · chip \($0)" } ?? ""))
                    .font(.appMicro)
                    .foregroundStyle(theme.textSecondary)
                    .lineLimit(1)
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

    @ViewBuilder private var detailPane: some View {
        if let p = platforms.first(where: { $0.id == selected }) {
            detail(p)
        } else if loading {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ContentUnavailableView("Select a \(kind.rawValue)", systemImage: section.icon,
                description: Text("No \(kind.rawValue) configuration in the graph"))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func detail(_ p: Platform) -> some View {
        // A board states none of the build facts itself: it names its chip, and the facts are the
        // chip's. So they are read from the chip entry already in this list — the alternative, three
        // empty cards, is what every board looked like before it could say what it carries.
        let facts = p.chip.flatMap { id in platforms.first { $0.id == id } } ?? p
        let blocks = p.capabilityBlocks
        return ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                header(p)
                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: 300, maximum: 380),
                                       spacing: ControlMetrics.cardSpacing)],
                    alignment: .leading,
                    spacing: ControlMetrics.cardSpacing
                ) {
                    card("Identity", "cpu", help: HelpContent.identity) {
                        row("Id", p.id)
                        row("OS", p.os)
                        if let family = p.family { row("Family", family) }
                        if let chip = p.chip { row("Chip", chip) }
                    }
                    if let blocks, !blocks.isEmpty {
                        if !blocks.provides.isEmpty {
                            card("Provides", "arrow.up.right.circle", help: HelpContent.provides) {
                                ForEach(blocks.provides) { valueRow($0.capability, $0.properties) }
                            }
                        }
                        if !blocks.realizes.isEmpty {
                            card("Realizes", "checkmark.circle", help: HelpContent.realizes) {
                                ForEach(blocks.realizes) { valueRow($0.capability, $0.properties) }
                            }
                        }
                        if !blocks.pins.isEmpty {
                            card("Pins", "cable.connector", help: HelpContent.pins) {
                                ForEach(blocks.pins) { valueRow($0.function, $0.properties) }
                            }
                        }
                        if !blocks.carries.isEmpty {
                            card("Carries", "link", help: HelpContent.carries) {
                                ForEach(blocks.carries) { valueRow($0.chip, $0.properties) }
                            }
                        }
                    } else {
                        card("Capabilities", "square.stack.3d.up", help: HelpContent.capabilities) {
                            Text(blocks == nil
                                 ? "Not in the graph yet — restart the app to seed it."
                                 : "None declared.")
                                .font(.appBody).foregroundStyle(theme.textSecondary)
                        }
                    }
                    buildCard(facts, chipId: p.chip == nil ? nil : facts.id)
                    // The BSP is the board's, and under ESP-IDF a vendor **component** — a name,
                    // not a crate with a version and features, so it is one row rather than a card
                    // of crate facts.
                    if let bsp = p.bsp {
                        card("BSP", "square.stack.3d.up", help: HelpContent.bsp) { row("Component", bsp) }
                    }
                    if let device = p.device {
                        card("Device", "antenna.radiowaves.left.and.right", help: HelpContent.device) {
                            if let mcp = device.mcp { row("MCP URL", mcp.url) }
                            if let deploy = device.deploy { row("Deploy to", deploy.dest) }
                        }
                    }
                }
                // Hints are prose, not facts: full width below the grid and rendered as markdown
                // (bullets, bold, inline code) rather than squeezed into a half-width cell as one
                // monospaced blob.
                if let hints = p.libraryHints, !hints.isEmpty {
                    card("Library hints", "text.book.closed", fillsHeight: false, help: HelpContent.libraryHints) {
                        MarkdownText(hints).textSelection(.enabled)
                    }
                }
            }
            .padding(16).frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func header(_ p: Platform) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(p.name).font(.appTitle2.weight(.bold))
                Text("\(p.resolvedKind.rawValue) · \(p.id)")
                    .font(.appSmall).foregroundStyle(theme.textSecondary)
            }
            Spacer()
            Button { Task { await reload() } } label: {
                Image(systemName: "arrow.clockwise").foregroundStyle(theme.accent)
            }.buttonStyle(QuietButtonStyle()).help("Reload from the graph")
        }
    }

    /// The build facts as one card: which chip's facts these are (a board states none itself), then
    /// the arch, the C toolchain and the sysroot.
    @ViewBuilder private func buildCard(_ facts: Platform, chipId: String?) -> some View {
        card("Build", "hammer", help: HelpContent.build) {
            if let chipId {
                sub("Chip") {
                    row("Chip", chipId)
                    row("Name", facts.name)
                }
            }
            sub("Architecture") {
                row("CPU family", facts.architecture.cpuFamily)
                row("CPU", facts.architecture.cpu)
                row("Endian", facts.architecture.endian)
                row("Triple", facts.architecture.targetTriple)
                if let m = facts.architecture.march { row("March", m) }
            }
            sub("Toolchain") {
                row("C", facts.toolchain.c); row("C++", facts.toolchain.cpp)
                row("ar", facts.toolchain.ar); row("strip", facts.toolchain.strip)
                if let ld = facts.toolchain.ld { row("Linker", ld) }
                if let pg = facts.toolchain.pkgconfig { row("pkgconfig", pg) }
                list("C args", facts.toolchain.cArgsExtra)
                list("C++ args", facts.toolchain.cppArgsExtra)
                list("Linker args", facts.toolchain.linkerArgsExtra)
            }
            sub("Sysroot") {
                row("Root", facts.sysroot.root)
                list("Lib dirs", facts.sysroot.libDirs)
                list("Include dirs", facts.sysroot.includeDirs)
                list("pkg-config libdir", facts.sysroot.pkgConfigLibdir)
            }
        }
    }

    // MARK: - Row helpers

    /// A card: the app's one surface (`cardStyle`) — rounded, hairline border, a titled header with
    /// an icon — so the detail pane reads as a grid of segments rather than one long column of rows.
    ///
    /// `fillsHeight` is for grid cards only: `LazyVGrid` sizes each row to its tallest card, so a card
    /// that only takes its natural height leaves dead space below it inside the row and the gap to the
    /// next row varies card to card. Filling the cell makes every card in a row the same height, so the
    /// only vertical gap is the grid's own fixed `spacing`. A full-width card outside the grid says
    /// `false` — there is no cell to fill, and `maxHeight: .infinity` there would chase the scroll
    /// view's unbounded height.
    private func card(_ title: String, _ icon: String, fillsHeight: Bool = true,
                      help: HelpTopic? = nil,
                      @ViewBuilder _ content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
            // The "?" sits at the card's trailing edge, where the detail header puts Reload: the
            // title stays a title, and a card's help is found where its own controls already are.
            HStack(spacing: ControlMetrics.spacing) {
                Label(title, systemImage: icon)
                    .font(.appHeading)
                    .foregroundStyle(theme.textPrimary)
                Spacer(minLength: 0)
                if let help {
                    HelpButton(topic: help)
                }
            }
            content()
        }
        .frame(maxWidth: .infinity, maxHeight: fillsHeight ? .infinity : nil, alignment: .topLeading)
        .cardStyle(theme: theme)
    }

    /// A sub-heading inside a card, for the build facts' own three parts.
    private func sub(_ title: String, @ViewBuilder _ content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title.uppercased())
                .font(.appMicro.weight(.bold))
                .foregroundStyle(theme.textSecondary)
            content()
        }
        // A blank line above each heading so the small-caps (`ARCHITECTURE`, `TOOLCHAIN`, …) don't
        // sit flush against the group above them, which read as compressed.
        .padding(.top, 8)
    }

    private func row(_ key: String, _ value: String) -> some View {
        HStack(alignment: .top) {
            Text(key).font(.appBody).foregroundStyle(theme.textSecondary)
                .frame(width: 118, alignment: .leading)
            Text(value).font(.appBody.monospaced()).textSelection(.enabled)
            Spacer(minLength: 0)
        }
    }

    private func list(_ key: String, _ items: [String]) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(key).font(.appBody).foregroundStyle(theme.textSecondary)
            ForEach(items, id: \.self) { Text($0).font(.appBody.monospaced()).textSelection(.enabled) }
        }
    }

    /// A named thing and its values: the name in monospace, then one row per property. A list or
    /// object value is summarised by `JSONValue.display`, so the row stays a row.
    private func valueRow(_ name: String, _ props: [String: JSONValue]) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(name).font(.appBody.monospaced()).textSelection(.enabled)
            if props.isEmpty {
                Text("—").font(.appSmall).foregroundStyle(theme.textTertiary)
            } else {
                ForEach(props.sorted(by: { $0.key < $1.key }), id: \.key) { key, value in
                    HStack(alignment: .top, spacing: 8) {
                        Text(key).font(.appSmall).foregroundStyle(theme.textSecondary)
                            .frame(width: 112, alignment: .leading)
                        Text(value.display).font(.appSmall.monospaced()).textSelection(.enabled)
                        Spacer(minLength: 0)
                    }
                }
            }
        }
        .padding(.vertical, 2)
    }
}

