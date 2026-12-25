import SwiftUI
import AppKit
import UniformTypeIdentifiers

/// A table cell's value: one string, or a stacked list of strings (a toolchain arg list, the
/// sysroot's include dirs). The two structures a config fact takes, so a row does not have to know
/// which one it holds.
private enum FactValue {
    case text(String)
    case items([String])
}

/// One ruled row of a fact table.
private struct FactRow: Identifiable {
    let key: String
    let value: FactValue
    var id: String { key }
}

/// A named group of fact rows — a capability, a companion, a pin function, or one of the Build
/// card's sub-sections. `name` is the band above the rows; an empty `rows` array draws the table's
/// `—` placeholder.
private struct FactGroup: Identifiable {
    let name: String
    let rows: [FactRow]
    var id: String { name }

    /// A capability's properties as rows, sorted by key so a table's order is the data's, not a
    /// dictionary's.
    init(name: String, properties: [String: JSONValue]) {
        self.name = name
        self.rows = properties
            .sorted { $0.key < $1.key }
            .map { FactRow(key: $0.key, value: .text($0.value.display)) }
    }

    init(name: String, rows: [FactRow]) {
        self.name = name
        self.rows = rows
    }
}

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
        // Re-read on first appear **and** whenever a chat turn reports it wrote a board or chip
        // (`platformsTick`). Keying the task on the tick is what makes a capture's new entry show
        // up without a manual reload — and its appearing is the proof the capture succeeded.
        .task(id: bridge.platformsTick) { await reload() }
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

    /// The entry point for capturing a new board or chip, on the screen that lists it.
    ///
    /// It opens the capture sheet — the same conversation the chat header's button opens — rather
    /// than asking here, because the capture's question needs a field with focus and room to be
    /// answered in. The latest reply is still echoed below while the sheet is closed, so the
    /// outcome stays visible on the list it was about.
    private var addEntry: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button {
                Task { await startCapture() }
            } label: {
                Label(addLabel, systemImage: "plus.rectangle.on.rectangle")
                    .font(.appSmall.weight(.semibold))
            }
            .buttonStyle(QuietButtonStyle())
            .help(addHelp)

            if let reply = lastCaptureReply {
                Text(reply.content)
                    .font(.appMicro)
                    .foregroundStyle(theme.textSecondary)
                    .lineLimit(4)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 8)
        .padding(.top, 8)
    }

    /// **Add board…** on the Boards screen, **Add chip…** on the Chips screen.
    private var addLabel: String {
        kind == .board ? "Add board…" : "Add chip…"
    }

    /// The entry's tooltip, naming what the capture writes.
    private var addHelp: String {
        kind == .board
            ? "Capture a new board into the catalogue"
            : "Capture a new chip into the catalogue"
    }

    /// Open the sheet for this screen's kind and send its capture prompt. The two prompts route to
    /// different intents (`board/capture` vs `chip/capture`), which is what makes the sheet's
    /// discipline — and what it is allowed to write — differ.
    private func startCapture() async {
        if kind == .board {
            await bridge.startBoardCapture()
        } else {
            await bridge.startChipCapture()
        }
    }

    /// The most recent assistant/system turn — the reply to a capture started from this screen.
    private var lastCaptureReply: ChatMessage? {
        bridge.messages.last { $0.role != .user }
    }

    // MARK: - Master

    private var sidebar: some View {
        VStack(spacing: 0) {
            addEntry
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
                // A board's picture, or a way to add one. The card is always present on a board so
                // a pictureless board has somewhere to put its picture; a chip has none to add —
                // a chip is silicon, not a thing you photograph.
                if p.resolvedKind == .board {
                    card("Board picture", "photo", fillsHeight: false, help: HelpContent.boardPicture) {
                        boardPicturePane(p)
                    }
                }
                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: 300, maximum: 380),
                                       spacing: ControlMetrics.cardSpacing)],
                    alignment: .leading,
                    spacing: ControlMetrics.cardSpacing
                ) {
                    card("Identity", "cpu", help: HelpContent.identity) {
                        flatTable(identityRows(p))
                    }
                    if let blocks, !blocks.isEmpty {
                        if !blocks.provides.isEmpty {
                            card("Provides", "arrow.up.right.circle", help: HelpContent.provides) {
                                bandedTable(blocks.provides.map {
                                    FactGroup(name: $0.capability, properties: $0.properties)
                                })
                            }
                        }
                        if !blocks.realizes.isEmpty {
                            card("Implements", "checkmark.circle", help: HelpContent.realizes) {
                                bandedTable(blocks.realizes.map {
                                    FactGroup(name: $0.capability, properties: $0.properties)
                                })
                            }
                        }
                        if !blocks.pins.isEmpty {
                            card("Pins", "cable.connector", help: HelpContent.pins) {
                                bandedTable(blocks.pins.map {
                                    FactGroup(name: $0.function, properties: $0.properties)
                                })
                            }
                        }
                        if !blocks.carries.isEmpty {
                            card("Companion", "link", help: HelpContent.carries) {
                                bandedTable(blocks.carries.map {
                                    FactGroup(name: $0.chip, properties: $0.properties)
                                })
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
                        card("BSP", "square.stack.3d.up", help: HelpContent.bsp) {
                            flatTable([FactRow(key: "Component", value: .text(bsp))])
                        }
                    }
                    if let device = p.device {
                        card("Device", "antenna.radiowaves.left.and.right", help: HelpContent.device) {
                            flatTable(deviceRows(device))
                        }
                    }
                }
                // Hints are prose, not facts: full width below the grid and rendered as markdown
                // (bullets, bold, inline code) rather than squeezed into a half-width cell as one
                // monospaced blob. Each hint carries the origin the capture recorded, and a hint
                // whose origin is not confirmed says so — the prompt reads them as authoritative,
                // so a person reading them should see which ones are still open.
                if let hints = p.libraryHints?.hints, !hints.isEmpty {
                    card("Library hints", "text.book.closed", fillsHeight: false, help: HelpContent.libraryHints) {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(hints, id: \.self) { hint in
                                VStack(alignment: .leading, spacing: 2) {
                                    MarkdownText(hint.text).textSelection(.enabled)
                                    if let source = hint.source {
                                        Text(
                                            hint.confirmed
                                                ? "Source: \(source)"
                                                : "To confirm, from: \(source)"
                                        )
                                        .font(.appSmall)
                                        .foregroundStyle(theme.textSecondary)
                                        .textSelection(.enabled)
                                    }
                                }
                            }
                        }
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

    /// The board's picture, and the control that puts a different one there.
    ///
    /// A picture the catalogue names is drawn, with **Replace Picture…** beneath it — the picture is
    /// the board's face, and a face you cannot change is a dead end once the wrong photo is picked.
    /// A board with none — or one whose file is gone — shows the placeholder and **Add Picture…**.
    /// Both controls open the same file browser and hand the choice to the core; only the label
    /// changes, because adding and replacing are the same act on a board that differs by one file.
    ///
    /// The control is what makes a pictureless board a place to put a picture rather than a blank
    /// the reader has to guess is intentional.
    @ViewBuilder private func boardPicturePane(_ p: Platform) -> some View {
        VStack(spacing: ControlMetrics.spacing) {
            if let image = p.image, BoardPicture.isAvailable(image) {
                BoardPicture(source: image)
                    .frame(maxWidth: .infinity)
                    .clipShape(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius))
                Button("Replace Picture…") { choosePicture(for: p) }
                    .buttonStyle(QuietButtonStyle())
                    .help("Choose a different image to use as this board's picture")
            } else {
                Image(systemName: "photo.badge.plus")
                    .font(.appTitle2)
                    .foregroundStyle(theme.textTertiary)
                Text("No picture yet")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                Button("Add Picture…") { choosePicture(for: p) }
                    .buttonStyle(QuietButtonStyle())
                    .help("Choose an image file to use as this board's picture")
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 12)
    }

    /// Choose an image for `p` and give it to the board as **`<board-id>.png`**.
    ///
    /// The panel is filtered to images so the core's own refusal is a backstop rather than the first
    /// thing a person hits. It is modal because the screen behind it holds no half-typed state — the
    /// choice *is* the whole operation.
    ///
    /// The picked file is not attached under its own name: `BoardPictureFile` re-encodes it as PNG
    /// and names it for the board, so two boards cannot end up sharing one `photo.png`, and a JPEG
    /// is never filed as `.png`. The person's original is left exactly where it is; only the copy
    /// the core makes lands in the catalogue.
    private func choosePicture(for p: Platform) {
        NSApp.activate(ignoringOtherApps: true)

        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Add"
        panel.message = "Choose a picture for \(p.name)"
        panel.allowedContentTypes = [.image]

        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task {
            guard let prepared = BoardPictureFile.prepare(url, for: p.id) else {
                reportPictureProblem(
                    "Couldn’t add that picture",
                    "“\(url.lastPathComponent)” isn’t an image Spire can read, so \(p.name) still has no picture."
                )
                return
            }
            // The temporary directory is ours and goes either way, so a failed attach leaves
            // nothing behind — and the picked file itself was never touched.
            defer { try? FileManager.default.removeItem(at: prepared.deletingLastPathComponent()) }
            if await bridge.setBoardPicture(board: p.id, imagePath: prepared.path) {
                // The core already re-seeded; re-read so the resolved path — and the picture — is
                // on screen in this same visit, not after a restart.
                await reload()
            } else {
                reportPictureProblem(
                    "Couldn’t save the picture",
                    "Spire couldn’t file the picture with \(p.name)’s board, so nothing was changed."
                )
            }
        }
    }

    /// Say what went wrong instead of quietly doing nothing — a silent no-op reads as a broken button.
    private func reportPictureProblem(_ message: String, _ detail: String) {
        let alert = NSAlert()
        alert.messageText = message
        alert.informativeText = detail
        alert.alertStyle = .warning
        alert.addButton(withTitle: "OK")
        alert.runModal()
    }

    /// The build facts as one card: which chip's facts these are (a board states none itself), then
    /// the arch, the C toolchain and the sysroot — each a band in the same table the capability
    /// cards use.
    @ViewBuilder private func buildCard(_ facts: Platform, chipId: String?) -> some View {
        card("Build", "hammer", help: HelpContent.build) {
            bandedTable(buildGroups(facts, chipId: chipId))
        }
    }

    // MARK: - Cards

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

    // MARK: - Fact tables

    /// The key column never drops below this, so a short label (`via`, `C`) keeps its distance from
    /// the column rule instead of hugging it.
    private static let tableKeyFloor: CGFloat = 92

    /// The key-column width that fits `keys` plus the cell's horizontal padding (8 leading, 6
    /// trailing), floored at `tableKeyFloor`.
    ///
    /// Each table has **one** key width, so every key cell in it is the same size. The width is
    /// fitted per table rather than fixed once for the screen: a capability's keys (`interface`,
    /// `resolution`) and the Build card's (`pkg-config libdir`) are not the same length. Capability
    /// keys top out below the floor, so every capability card lands on 92pt and they line up across
    /// the grid; only Build widens, keeping its longest key on one line.
    private func keyWidth(for keys: [String]) -> CGFloat {
        let font = NSFont.systemFont(ofSize: AppTextScale.small)
        let widest = keys.map { ($0 as NSString).size(withAttributes: [.font: font]).width }.max() ?? 0
        return max(Self.tableKeyFloor, ceil(widest) + 8 + 6)
    }

    /// One row across the key and value columns: the key in the fixed column, `value` filling the
    /// rest. Both rules are drawn on the row, which already spans the full width and full height —
    /// a rule on a cell would fall short of the row when a value wraps to a second line.
    @ViewBuilder private func tableRow<Content: View>(
        _ key: String, keyWidth: CGFloat, @ViewBuilder value: () -> Content
    ) -> some View {
        HStack(alignment: .top, spacing: 0) {
            Text(key)
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .padding(.leading, 8)
                .padding(.trailing, 6)
                .padding(.vertical, 5)
                .frame(width: keyWidth, alignment: .leading)
            value()
                // A wrapped value must be allowed its full height: without this the cell can be
                // given a shorter height than its text needs and the last wrapped line truncates
                // with an ellipsis instead of drawing.
                .fixedSize(horizontal: false, vertical: true)
                .padding(.leading, 10)
                .padding(.trailing, 8)
                .padding(.vertical, 5)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .overlay(alignment: .leading) {
            Rectangle().fill(theme.border).frame(width: 1).offset(x: keyWidth)
        }
        .overlay(alignment: .bottom) { tableRule }
    }

    /// A single-line value cell. Monospaced and selectable: a fact is copied into a config, not read
    /// aloud.
    private func tableText(_ value: String) -> some View {
        Text(value)
            .font(.appSmall.monospaced())
            .textSelection(.enabled)
    }

    /// A multi-line value cell — a toolchain arg list, the sysroot's dirs — one selectable line per
    /// item. An empty list shows the table's `—` rather than a blank cell.
    @ViewBuilder private func tableItems(_ items: [String]) -> some View {
        if items.isEmpty {
            Text("—")
                .font(.appSmall)
                .foregroundStyle(theme.textTertiary)
        } else {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(items, id: \.self) { item in
                    Text(item).font(.appSmall.monospaced()).textSelection(.enabled)
                }
            }
        }
    }

    /// A banded header: the group's name, full width, on the button tint. It spans both columns, so
    /// it reads as the table's section header rather than a third cell.
    private func tableBand(_ name: String) -> some View {
        Text(name)
            .font(.appBody.monospaced())
            .foregroundStyle(theme.textPrimary)
            .textSelection(.enabled)
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.buttonBackground)
            .overlay(alignment: .bottom) { tableRule }
    }

    /// A full-width placeholder for a group that names a thing but states no values under it.
    private func tableEmptyRow() -> some View {
        Text("—")
            .font(.appSmall)
            .foregroundStyle(theme.textTertiary)
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(alignment: .bottom) { tableRule }
    }

    /// A flat ruled table — rows with no section band, for a card whose card title is already the
    /// header (Identity, BSP, Device).
    @ViewBuilder private func flatTable(_ rows: [FactRow]) -> some View {
        let width = keyWidth(for: rows.map(\.key))
        VStack(alignment: .leading, spacing: 0) {
            if rows.isEmpty {
                tableEmptyRow()
            } else {
                ForEach(rows) { factRow($0, keyWidth: width) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// A banded ruled table — one tinted band per named group, its rows ruled below. Every
    /// capability card (Provides, Implements, Pins, Companion) and the Build card read this way.
    @ViewBuilder private func bandedTable(_ groups: [FactGroup]) -> some View {
        let width = keyWidth(for: groups.flatMap(\.rows).map(\.key))
        VStack(alignment: .leading, spacing: 0) {
            ForEach(groups) { group in
                tableBand(group.name)
                if group.rows.isEmpty {
                    tableEmptyRow()
                } else {
                    ForEach(group.rows) { factRow($0, keyWidth: width) }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private func factRow(_ row: FactRow, keyWidth: CGFloat) -> some View {
        switch row.value {
        case .text(let value):
            tableRow(row.key, keyWidth: keyWidth) { tableText(value) }
        case .items(let items):
            tableRow(row.key, keyWidth: keyWidth) { tableItems(items) }
        }
    }

    /// A horizontal cell rule, in the visible border colour rather than the near-invisible divider
    /// the panes use for section breaks.
    private var tableRule: some View {
        Rectangle().fill(theme.border).frame(height: 1)
    }

    // MARK: - Fact rows per card

    private func identityRows(_ p: Platform) -> [FactRow] {
        var rows = [FactRow(key: "Id", value: .text(p.id)),
                    FactRow(key: "OS", value: .text(p.os))]
        if let family = p.family { rows.append(FactRow(key: "Family", value: .text(family))) }
        if let chip = p.chip { rows.append(FactRow(key: "Chip", value: .text(chip))) }
        return rows
    }

    private func deviceRows(_ device: PlatformDevice) -> [FactRow] {
        var rows: [FactRow] = []
        if let mcp = device.mcp { rows.append(FactRow(key: "MCP URL", value: .text(mcp.url))) }
        if let deploy = device.deploy {
            rows.append(FactRow(key: "Deploy to", value: .text(deploy.dest)))
        }
        return rows
    }

    /// The Build card's groups. A chip states its own facts, so the "Chip" band appears only when
    /// the card is drawn for a board that names one.
    private func buildGroups(_ facts: Platform, chipId: String?) -> [FactGroup] {
        var groups: [FactGroup] = []
        if let chipId {
            groups.append(FactGroup(name: "Chip", rows: [
                FactRow(key: "Chip", value: .text(chipId)),
                FactRow(key: "Name", value: .text(facts.name)),
            ]))
        }

        var arch = [
            FactRow(key: "CPU family", value: .text(facts.architecture.cpuFamily)),
            FactRow(key: "CPU", value: .text(facts.architecture.cpu)),
            FactRow(key: "Endian", value: .text(facts.architecture.endian)),
            FactRow(key: "Triple", value: .text(facts.architecture.targetTriple)),
        ]
        if let march = facts.architecture.march {
            arch.append(FactRow(key: "March", value: .text(march)))
        }
        groups.append(FactGroup(name: "Architecture", rows: arch))

        var toolchain = [
            FactRow(key: "C", value: .text(facts.toolchain.c)),
            FactRow(key: "C++", value: .text(facts.toolchain.cpp)),
            FactRow(key: "ar", value: .text(facts.toolchain.ar)),
            FactRow(key: "strip", value: .text(facts.toolchain.strip)),
        ]
        if let ld = facts.toolchain.ld {
            toolchain.append(FactRow(key: "Linker", value: .text(ld)))
        }
        if let pkgconfig = facts.toolchain.pkgconfig {
            toolchain.append(FactRow(key: "pkgconfig", value: .text(pkgconfig)))
        }
        toolchain.append(FactRow(key: "C args", value: .items(facts.toolchain.cArgsExtra)))
        toolchain.append(FactRow(key: "C++ args", value: .items(facts.toolchain.cppArgsExtra)))
        toolchain.append(FactRow(key: "Linker args", value: .items(facts.toolchain.linkerArgsExtra)))
        groups.append(FactGroup(name: "Toolchain", rows: toolchain))

        groups.append(FactGroup(name: "Sysroot", rows: [
            FactRow(key: "Root", value: .text(facts.sysroot.root)),
            FactRow(key: "Lib dirs", value: .items(facts.sysroot.libDirs)),
            FactRow(key: "Include dirs", value: .items(facts.sysroot.includeDirs)),
            FactRow(key: "pkg-config libdir", value: .items(facts.sysroot.pkgConfigLibdir)),
        ]))

        return groups
    }
}

