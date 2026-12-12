import SwiftUI
import AppKit
import UniformTypeIdentifiers

/// **The application's design, in the pane that owns the tree** — and, when it has none, the two ways
/// to give it one.
///
/// An ESP-IDF application is created as a **skeleton**: named, placed and built against a library, and
/// carrying no composition. That is deliberate — the file states what the application *is*, so a
/// scaffold that wrote an empty one would be a tree claiming a design it does not have, and this card
/// could no longer tell an undesigned application from a designed one. What the skeleton is missing is
/// the design, and this is where it is added.
///
/// **There are two doors, and the second is a conversation.** A person who already has a
/// `composition.spire` opens it; a person who has only a sentence picks the board, describes the
/// application, and *Start composing* opens the assistant **in this pane**, seeded with both answers
/// and the project's root. The assistant composes through the core's own door
/// (`createProject/ComposeApplication`), which writes `composition.spire` into this tree — the brief
/// read out of the description, the board's real facts in front of the model, and the answer held to
/// the same parser and the same six rules a file on a tree is. The card reads the file back and shows
/// it as the review. Neither door renders a design in Swift: what is reviewed is always something the
/// core validated. Then, and only then, *Scaffold in detail* — the pipeline that applies the design to
/// the library, writes the tree from it, fills it, checks the tree against it, settles its managed
/// dependencies and builds.
///
/// A composed design is **written into the tree it belongs to** (the root the seed states), so the
/// design outlives this window and the file the scaffold reads is the file a person can edit. Where the
/// tree already states a design a person has edited, the core keeps theirs and says so — see
/// `ApplicationAuthoring.compositionNote` — rather than replacing a file that is not the tool's.
///
/// The pipeline is `ApplicationAuthoring`, the same one a creation runs when it is handed a design, so
/// "designed at creation" and "designed in the project" are one pipeline over one root rather than two
/// implementations that would have to be kept saying the same thing. The scaffold is idempotent over
/// an existing root by the core's own rule (`idf_projects::design_for_scaffold` never renders over a
/// composition the tree states), which is what makes the second door safe.
///
/// A designed application keeps the surface it had — the design, named in the pane, one click away —
/// except that the window `Open design` opens **edits** it: the composition is checked against the core
/// as it is typed (`CompositionViewer`), so a design is changed where it is read rather than in a text
/// editor and a round trip. This card only *becomes* something when there is something to do.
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

    /// **The sentence a design is composed from**, when the tree has none.
    @State private var described = ""
    /// The **boards** a design can be held against — the catalogue's own entries, so the chip and the
    /// BSP that travel with the design are the board's rather than a person's typing. A composed design
    /// is checked against that board's wiring, so this is the one thing the compose door cannot guess.
    @State private var boards: [Platform] = []
    @State private var boardId: String = ""

    /// Whether the **conversation** is open in this pane. The compose step seeds it from the board and
    /// the description; from then on the chat is the engine, and a model that asks something is
    /// answered here rather than in a sheet.
    @State private var composing = false
    /// The board the conversation was seeded with, kept for the review's own sentence: a catalogue
    /// reload that removes the chosen board must not make the card forget what it composed for.
    @State private var composingBoardName: String?
    /// Guards the read-back against two triggers (the reply flag and the end of a turn) racing.
    @State private var refreshing = false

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
            } else if hasDesign == true, authoring.reviewed == nil {
                // Nothing to add *here*: the tree states its design, and the way to change it is the file
                // — opened by `Open design` above, which edits it and saves only a design that holds.
                Text("This application states its design in `composition.spire`. The units below are "
                     + "written from it, and it is changed through `Open design` above or by editing "
                     + "that file.")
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
                // Either the tree states nothing yet, or it states the design the conversation just
                // wrote and the review is the next step — `undesigned` draws both, because a composed
                // design is still one nothing has been scaffolded from.
                undesigned
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
        .task(id: project.root) { await read() }
        // The catalogue, and again whenever it moves — a board captured in another pane has to be
        // choosable here without reopening the project.
        .task(id: bridge.platformsTick) { await loadBoards() }
        // **A turn that wrote a composition moved this tree.** Reading the design back is what turns
        // the conversation into the review and *Scaffold in detail*; the tick is the core's own flag,
        // and the end of any turn is the fallback that keeps a core without the flag usable.
        .task(id: bridge.compositionTick) { await refreshComposedDesign() }
        .onChange(of: bridge.isProcessing) { _, processing in
            guard !processing else { return }
            Task { await refreshComposedDesign() }
        }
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
            // The design itself, in a window of its own — read and **edited** there. A tree that has
            // been given its composition this way comes back stating it, so the read is re-run when the
            // panel says a save landed rather than leaving this card claiming there is no design.
            if hasDesign == true {
                Button {
                    CompositionViewerPortal.open(bridge: bridge, theme: theme, root: project.root) {
                        // A save landed, so the file is the design now — a review read back from the
                        // conversation has served its purpose and must not outlive the edit.
                        authoring.endReview()
                        Task { await read() }
                    }
                } label: {
                    Label("Open design", systemImage: "square.and.pencil")
                        .font(.appSmall)
                }
                .buttonStyle(QuietButtonStyle())
                .help("The composition this application is written from — edit it and it is checked as "
                      + "you type")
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
            Text(origin(of: reviewed))
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .lineLimit(2)
                .truncationMode(.middle)
                .textSelection(.enabled)
            // What the compose door did with the file — that it wrote it, or the core's note naming the
            // file to edit because a person's own was kept. Nothing to say for a design opened from a
            // file: it came *out* of one.
            if let note = authoring.compositionNote {
                Text(note)
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            DesignReviewView(design: reviewed.design)
        } else {
            Text("This application has no composition yet: it is a skeleton, and the tree states no "
                 + "design. Pick the board it is built for, say what it should do, and the assistant "
                 + "composes one with the core — the board's real facts in front of it and the answer "
                 + "held to the composition's own rules. The conversation is here, in this pane, and "
                 + "the file lands in this project. Or open a `composition.spire` you already have. "
                 + "Either way the design is reviewed before anything is written, and “Scaffold in "
                 + "detail” then applies its components to the library, writes the tree from it, "
                 + "fills it, checks the tree against it and builds it.")
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 2)

            if composing {
                composeConversation
            } else {
                composeDoor
                Button {
                    chooseComposition()
                } label: {
                    Label("Open composition.spire…", systemImage: "doc.badge.plus")
                        .font(.appSmall)
                }
                .buttonStyle(QuietButtonStyle())
                .disabled(authoring.isCreating)
            }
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
        // The same for the other core note — a component record it could not read, so a requirement a
        // person wrote is not in the build and the components that lost one are named.
        if let recordsWarning = authoring.recordsWarning {
            Text(recordsWarning)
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

    // MARK: - The describe step

    /// **The step that starts from words**: the board, the description, and one button that opens the
    /// conversation.
    ///
    /// **The board comes first.** It is the one input the design is *resolved against* — its chip and
    /// BSP must agree with its wiring, or the build fails on hardware minutes later — and asking for it
    /// before the prose makes the sentence read as being about a real board rather than about a form.
    /// The board is a picker over the catalogue, never a text field, for that reason.
    ///
    /// Then the description, in the box the app uses for every prose input, and **Start composing**.
    /// The button does not compose by itself: it seeds the assistant with these two answers and this
    /// project's root, and the assistant composes through the core's own door (`ComposeApplication`),
    /// which writes `composition.spire` into the tree. A model that asks something is answered in the
    /// chat that opens under this step — the conversation is in the pane, not in a sheet.
    ///
    /// What is *missing* is named at its own control (`boardHint` / `descriptionHint`), one thing at a
    /// time, so a disabled button says what to do rather than leaving a person to interpret greyed
    /// chrome. A refusal — a description too thin to read, a model that answered nothing usable, a
    /// board whose entry cannot be loaded — arrives as `authoring.failure` below this block, in the
    /// core's own words.
    private var composeDoor: some View {
        VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("Board")
                boardPicker
                if let hint = boardHint { blockingHint(hint) }
            }

            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("Describe it")
                descriptionBox
                if let hint = descriptionHint { blockingHint(hint) }
            }

            HStack(spacing: 8) {
                Spacer(minLength: 0)
                Button {
                    startComposing()
                } label: {
                    Label("Start composing", systemImage: "bubble.left.and.bubble.right")
                }
                .buttonStyle(PrimaryButtonStyle(theme: theme))
                .disabled(!canCompose)
                .help("Open the assistant here with this board and description, and have it compose "
                      + "the design")
            }

            Text(composeHint)
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(ControlMetrics.cardPadding)
        .fieldWell()
    }

    /// **The conversation the compose step opens**, inline in the pane.
    ///
    /// The same `ChatPanelView` the floating panel and the authoring sheet show — one transcript, one
    /// `sendChatMessage` — given the card's width and a fixed height so it does not push the review or
    /// the scaffold control off a scrolling pane. The authoring shortcuts are withheld: this card *is*
    /// the way to author an application here, and a header that re-opened a sheet would be the second
    /// door the board-first flow exists to remove. The composer takes focus because the seeded turn
    /// usually ends in a question, and an answer must have somewhere to be typed.
    private var composeConversation: some View {
        ChatPanelView(
            compact: true,
            title: "Composing with the assistant",
            showsAuthoringShortcuts: false,
            focusesComposer: true
        )
        .frame(height: 340)
        .fieldWell()
    }

    /// **The description itself: a box, not a line.**
    ///
    /// It was a `TextField` with `axis: .vertical` and `lineLimit(3...6)`, and on macOS that field is
    /// one line tall whatever the limit asks — a rounded-border field does not grow with its axis, so the
    /// one input in this door a person actually *writes* arrived the smallest thing on the card, and a
    /// sentence or two could only be read through a single-line window. A description is a paragraph, so
    /// the control is the one the app already uses for every prose box (`ComponentSheet`,
    /// `SpecDesignView`, `CompositionViewer`): a `TextEditor` in a field well, tall enough for six lines
    /// at `appBody` and scrolled past that.
    ///
    /// The placeholder is an **overlay**, because a `TextEditor` has none — the same arrangement
    /// `SpecDesignView` uses for its freeform box, inset to sit where the editor draws its first line.
    /// The inset is the editor's own padding (6) plus the 5pt a text view keeps at the line's leading
    /// edge, so the hint and the typing start in the same place.
    ///
    /// The box carries its own `fieldWell()` even though the door is already a well: the two fills are
    /// the same text surface, so the well's hairline is the edge that makes this read as a box to type
    /// in rather than as the panel showing through.
    private var descriptionBox: some View {
        TextEditor(text: $described)
            .font(.appBody)
            .frame(height: 130)
            .scrollContentBackground(.hidden)
            .padding(6)
            .fieldWell()
            .overlay(alignment: .topLeading) {
                if described.isEmpty {
                    Text(Self.descriptionPlaceholder)
                        .font(.appBody)
                        .foregroundStyle(theme.textTertiary)
                        .padding(.horizontal, 11)
                        .padding(.vertical, 6)
                        .allowsHitTesting(false)
                }
            }
            .disabled(authoring.isCreating)
    }

    /// What an empty box asks for: a real sentence from the card's own subject, so the size of the answer
    /// is legible before the first keystroke.
    private static let descriptionPlaceholder =
        "A CO₂ meter that shows the reading on a small screen and logs to the console"

    /// The board the design is composed for — the catalogue's own entries, named by the catalogue.
    ///
    /// A picker rather than a text field, because a board is the one input whose *derived* answers
    /// (`chip`, `bsp`) the design is resolved against: typing one would be typing three facts that have
    /// to agree, and a disagreement is a build failing on hardware. Empty catalogue = the picker says
    /// it is empty and Compose stays disabled — the honest answer, rather than a free-text fallback
    /// that could send a board name nothing can resolve.
    ///
    /// The title is for VoiceOver only (`.labelsHidden()`): what a person reads above this control is
    /// `SectionHeading("Board")`, and the title that used to be empty left the control unnamed to both.
    private var boardPicker: some View {
        Picker("Board", selection: $boardId) {
            if boards.isEmpty {
                Text("No boards in the catalogue").tag("")
            } else {
                // A row for "nothing chosen yet", so the control says what it wants instead of drawing
                // blank until a board is picked — and so a choice can be taken back.
                Text("Choose the board…").tag("")
                ForEach(boards) { board in
                    Text(board.chip.map { "\(board.name) — \($0)" } ?? board.name).tag(board.id)
                }
            }
        }
        .labelsHidden()
        .disabled(authoring.isCreating || boards.isEmpty)
        .help("The board this application is built for — the design is checked against its wiring")
    }

    /// What the description half still needs, named **under the field** and only while it is the thing
    /// to do next.
    ///
    /// The board is asked for first, so a description hint on an untouched form would be the second
    /// warning at once — noise, not guidance. Until a board is chosen there is nothing to describe
    /// *for*, and the board's own line says what to do.
    private var descriptionHint: String? {
        guard !boards.isEmpty, chosenBoard != nil else { return nil }
        return isDescribed ? nil : "Write a sentence or two about what this application should do."
    }

    /// What the board half still needs, named **under the picker**.
    ///
    /// The empty catalogue is stated from the start: the picker is disabled in that state, and a
    /// disabled control with no reason beside it is the puzzle this card just stopped setting. On a
    /// catalogue with boards, the picker is the first thing to answer, so its line is the one the
    /// untouched form carries.
    private var boardHint: String? {
        if boards.isEmpty {
            return "The board catalogue has no boards yet, so there is nothing to compose against: "
                + "add one from Foundation, or open a composition.spire instead."
        }
        guard chosenBoard == nil else { return nil }
        return "Choose the board this application is built for — the design is checked against its "
            + "pins, devices and buses."
    }

    /// A control's gap, drawn **at the control** in the warning tone the card already uses for the
    /// core's own note (`designWarning`), rather than as a footnote under a greyed-out button.
    private func blockingHint(_ text: String) -> some View {
        Label(text, systemImage: "exclamationmark.circle")
            .font(.appMicro)
            .foregroundStyle(.orange)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// Whether the sentence is there yet — the one predicate the button and both hints agree on.
    private var isDescribed: Bool {
        !described.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// What **Start composing** *does*: the consequence, not a condition. The gap, when there is one,
    /// is named at its own control (`boardHint` / `descriptionHint`).
    private var composeHint: String {
        "Start composing opens the assistant here with this board and this description. It composes "
            + "through the core, writes `composition.spire` into this project — keeping a file you "
            + "have edited — and shows you the design before anything else is written."
    }

    private var chosenBoard: Platform? {
        boards.first { $0.id == boardId }
    }

    private var canCompose: Bool {
        // A turn already in flight is not seeded twice: the conversation is shared, and a second
        // seed would land in the middle of the first answer.
        !authoring.isCreating && !bridge.isProcessing && chosenBoard != nil && isDescribed
    }

    /// Where a reviewed design came from — the file it was opened from, or the description it was
    /// composed from. One line, because the review below it is the interesting part; what the compose
    /// door did with the *file* is `compositionNote` beside it, and this sentence deliberately does not
    /// claim the tree's design, because a kept file means the tree states something else.
    private func origin(of reviewed: ApplicationAuthoring.Reviewed) -> String {
        guard reviewed.source == ApplicationAuthoring.composedSource else {
            return "Opened from \(reviewed.composition) — the design below is that file's."
        }
        return "Composed from the description for \(chosenBoardName) — the design below is what the "
            + "core composed."
    }

    /// The board's name for the compose sentence: the board the conversation was seeded with, then the
    /// picker's current choice, then the id the design itself carries (a compose can outlive a
    /// catalogue reload).
    private var chosenBoardName: String {
        if let composingBoardName { return composingBoardName }
        if let chosenBoard { return chosenBoard.name }
        if let board = authoring.reviewed?.design.board.board, !board.isEmpty { return board }
        return "this board"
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
    /// Same data and same structure as the creation sheet's — the log is the pipeline's, and a person who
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

    // MARK: - The actions

    /// **Open the conversation** from the two answers the card asked for — the board-first flow's
    /// first turn.
    ///
    /// Earlier this called `createProject/ComposeApplication` directly, and the pane held the answer.
    /// Now the assistant is the engine: the seed states the board exactly as the catalogue does (id,
    /// chip, BSP), the person's description, and this project's root, so the model composes through
    /// the core's own door and the door writes `composition.spire` into the tree. That is what makes
    /// the design durable and what lets a model ask a question in the same conversation.
    ///
    /// `composing` flips **before** the turn is sent: the chat must be on screen while the first
    /// answer is still arriving, and the read-back below keys on it.
    private func startComposing() {
        guard let board = chosenBoard, board.chip != nil else { return }
        let text = described.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        // A new conversation is a new attempt: the last one's failure, note and log are about a
        // design this turn has not asked for.
        authoring.clearReview()
        composingBoardName = board.name
        composing = true
        Task {
            await bridge.startApplicationCompose(
                description: text,
                board: board,
                root: project.root,
                libraryRoot: libraryRoot
            )
        }
    }

    /// **After a turn in the conversation**, read the tree back: a composition the chat wrote is the
    /// review the card offers, and the review is what *Scaffold in detail* runs.
    ///
    /// Two triggers reach this — the reply's `composition_changed` flag and the end of any chat turn —
    /// and both can fire for one turn, so a guard keeps the log from being written twice. A turn that
    /// wrote nothing (the model asked a question, or was refused) leaves the conversation up and the
    /// answer where the person can read and reply to it.
    private func refreshComposedDesign() async {
        guard composing, !refreshing, !authoring.isCreating else { return }
        refreshing = true
        defer { refreshing = false }
        // No spinner: this read runs *under* the conversation, and replacing the chat with
        // "Reading the design…" for a frame would make a turn's end look like a page change.
        await read(showingSpinner: false)
        guard hasDesign == true, authoring.reviewed == nil else { return }
        await authoring.reviewComposedDesign(bridge: bridge, root: project.root)
        if authoring.reviewed != nil { composing = false }
    }

    /// The boards the catalogue knows — the same source, and the same filter, the build leg's target
    /// list and the component sheet's chip picker read.
    ///
    /// Read once per view and again whenever the catalogue moves (`platformsTick`), because a board
    /// captured in another pane has to be choosable here without reopening the project. A chosen board
    /// that a reload no longer has is cleared rather than left selected-but-missing.
    private func loadBoards() async {
        let found = await bridge.fetchPlatforms()
            .filter { $0.os == "esp-idf" && $0.kind == "board" }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        await MainActor.run {
            boards = found
            if !boards.contains(where: { $0.id == boardId }) { boardId = "" }
        }
    }

    /// The library a creation would have defaulted to — the same one `scaffoldInDetail` hands the
    /// pipeline, so a design is composed against the components it will actually compose, and its
    /// `source: existing` claims are checked against the library that will supply them.
    private var libraryRoot: String? {
        CreateProjectSheet.defaultLibrary(for: ApplicationAuthoring.applicationStructure)
    }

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
                // The library a creation would have defaulted to — see [`libraryRoot`]. The tree does
                // not record one, so the default is the only answer that is not a guess, and it is the
                // same tree the `spire-idf` corpus names, which is what the fill reads the components'
                // own `SPIRE.md` from.
                libraryRoot: libraryRoot,
                design: reviewed
            )
            guard outcome == .created else { return }
            // The tree changed under the pane: the units are new, the composition is new, and the
            // design is no longer missing. The review has served its purpose — the file states the
            // design and the units are written from it — so the card goes back to the designed
            // surface rather than offering the same scaffold again.
            authoring.endReview()
            await bridge.reanalyzeQuietly(root: project.root)
            await read()
        }
    }

    // MARK: - Reading the tree

    /// Whether this tree states a design — `project/applicationDesign`, which answers `design == nil`
    /// (and no error) for an application that has none.
    ///
    /// `showingSpinner` is `false` for the read that follows a chat turn: that read happens under the
    /// conversation, and swapping the whole card for the progress row would make a turn's end look
    /// like a page change. Every other caller is a first read or an explicit retry, and shows it.
    private func read(showingSpinner: Bool = true) async {
        if showingSpinner { reading = true }
        let found = await bridge.fetchApplicationDesign(root: project.root)
        await MainActor.run {
            readFailure = found.error
            hasDesign = found.design != nil
            reading = false
        }
    }
}

