import Foundation
import Observation

/// **What a reviewed `composition.spire` earns**: the pipeline that applies a design to its library,
/// scaffolds the application from it, fills that scaffold, checks the tree against the design,
/// settles the managed dependencies and builds.
///
/// It is a type of its own because it has **two doors**. A project creation opens it with no design
/// at all — an ESP32 application is now created as a *skeleton*, named and placed like every other
/// project, and designed inside that skeleton — and the pane that does the designing opens it with
/// the composition a person just opened and approved. Both doors are the same pipeline, so there is
/// one account of what creating an application costs rather than two that would have to be kept
/// saying the same thing.
///
/// The state here is the pipeline's, not a view's: what it is doing, what it has done, what it
/// failed on. A sheet and a pane both draw it, and neither owns it — which is what lets the account
/// of a run outlive the control that started it.
///
/// Nothing here decides *whether* to run. That is the caller's: the sheet's Create button, the
/// pane's "Scaffold in detail". This type decides what running means.
@MainActor
@Observable
final class ApplicationAuthoring {
    // MARK: - What was reviewed

    /// A composition a person opened and approved, held **exactly as the core returned it**.
    ///
    /// `spec` is the core's own JSON, carried back untouched: what is reviewed is what gets
    /// scaffolded, with no round trip through the decoded type in between. `design` is the same
    /// document for reading (the review, the chip both the scaffold and the build run for), and
    /// `source` is the *door* the core named for it — `composition_file` for a file a person wrote,
    /// which is the only door there is now. The scaffold records the door as the decision behind the
    /// composition it writes, and nothing in a composition says who chose it, so it travels beside
    /// the spec rather than being re-derived.
    struct Reviewed {
        /// The design as it came back, for reading.
        let design: ApplicationDesign
        /// The spec as it must go back — untouched.
        let spec: [String: Any]
        /// The door the core named for this design, or `nil` when it named none.
        let source: String?
        /// The `composition.spire` it was opened from, named on the review so a person knows which
        /// file to edit if they disagree with any of it.
        let composition: String
        /// The composition's own `justification` — **the goal the fill is handed**.
        ///
        /// The fill is told *why* this application exists beside the composition it is filling, and
        /// the file states it, which is exactly the sentence to pass on rather than an empty string
        /// nothing would back. `nil` when the composition justifies nothing.
        let goal: String?
    }

    /// How a run ended, from the caller's point of view. `created` is the only answer that lets a
    /// caller hand the person over to the project; `stopped` means the pipeline said something and
    /// the caller has to keep showing it (see [`failure`]).
    enum Outcome: Equatable { case created, stopped }

    // MARK: - The creation log

    /// One line of [`creationLog`]: when it happened, what happened, and — on the line that closes a
    /// phase — how long that phase took.
    ///
    /// Kept as data rather than a pre-formatted string so the view can colour it and a test can pin
    /// the format without a view. The `kind` is what the line *is*, and it is also how it is drawn:
    /// a phase opening, a phase closing, an item that landed, or one that did not.
    struct CreationLogLine: Identifiable {
        enum Kind { case phase, done, ok, failed }

        let id = UUID()
        /// The wall-clock moment the line was written.
        let stamp: Date
        /// The line's text, without the stamp or the duration — those are the view's to add.
        let text: String
        /// The phase's own duration, on the line that closes it; `nil` on the line that opens one.
        let elapsed: TimeInterval?
        let kind: Kind

        /// Not isolated, because a log line is a value: the view draws it, and a test pins its format
        /// without a view — both outside this type's isolation for a reason.
        nonisolated init(stamp: Date, text: String, elapsed: TimeInterval?, kind: Kind) {
            self.stamp = stamp
            self.text = text
            self.elapsed = elapsed
            self.kind = kind
        }

        /// `14:09:37  12s  Filled: 8 step(s) planned` — the one line the view draws.
        nonisolated var rendered: String {
            var out = ApplicationAuthoring.logStamp(stamp)
            if let elapsed { out += "  " + ApplicationAuthoring.durationText(elapsed) }
            return out + "  " + text
        }
    }

    /// The in-view bound on [`creationLog`]. Long enough to hold a whole creation — a design, a fill,
    /// a scaffold and a first build's own lines — and short enough that a chatty stream cannot grow
    /// view state without bound. The file log is the unbounded one.
    nonisolated static let logLimit = 400

    // MARK: - What the pipeline is doing

    /// The composition a person opened and approved, or `nil` while there is none. Set by
    /// [`openComposition`] and cleared by [`clearReview`]; [`run`] is handed it, so a run that was
    /// never reviewed is a run with no design — the bare skeleton.
    private(set) var reviewed: Reviewed?

    /// What the pipeline is doing, as one word for the current phase. The phases are worth naming: a
    /// scaffold is instant and a fill is a model call, and a person watching deserves to know which
    /// one they are waiting on. The *history* of those phases — each with the time it took — is
    /// [`creationLog`], which is what turns a long wait into an account of where it went.
    private(set) var progress: String?

    /// Every phase the pipeline has run, in order. Bounded (see [`logLimit`]) because a first build
    /// streams a line at a time and view state is not a log file (the file is `spire-scaffold.log`).
    private(set) var creationLog: [CreationLogLine] = []

    /// The last line the build streamed, so a first build that compiles the framework — and whatever
    /// the composition pinned — from source reads as forward motion rather than a still spinner.
    private(set) var liveBuildLine: String?

    /// True only while the *first* build is running. It gates the note that explains why that build is
    /// slow, which is worth saying only for the build that pays for it — the rebuild after a repair
    /// reuses the work and finishes in seconds.
    private(set) var firstBuild = false

    /// Why *this* first build is slow, said in terms of what the manifest actually pinned — written
    /// from the finalized dependency list, because before the manifest is finalized the answer is the
    /// scaffold's guess rather than the composition's. `nil` until the dependencies are settled.
    private(set) var firstBuildNote: String?

    /// The one thing that stopped the run, in the terms the caller should show — a build failure
    /// carries the toolchain's own text. `nil` means nothing has stopped it.
    private(set) var failure: String?

    /// **The core's own words, when the tree already had a design.** Not a failure: the tree keeps its
    /// design (that is the rule, and a design changes by editing `composition.spire`), so nothing is
    /// refused, undone or re-run. But the review step showed the *dropped* decomposition, and a person
    /// handed a project with no note has been told the wrong thing about their own project. Shown
    /// while the rest of the pipeline runs and kept in [`creationLog`], which is the account of the run
    /// that outlives it.
    private(set) var designWarning: String?

    /// **The core's own words, when the library's component records could not be read.** Not a failure
    /// either: the scaffold states the catalogue's answer and carries on. But a requirement a person
    /// wrote is then absent from the build, and the core names the components it lost — so it is said
    /// in [`designWarning`]'s voice, beside it, and kept in [`creationLog`], for the same reason.
    private(set) var recordsWarning: String?

    /// **What the composition's own file has to say** — that the composed design was written into the
    /// tree, or the core's note naming the file a person has to edit because *theirs* was kept.
    ///
    /// Set by [`compose`] and cleared by every other door, because it is about one write: a design
    /// opened from a file already lives in one, and a re-compose says what its own write did. Not a
    /// failure — a kept file is the rule working — which is why it is drawn in the notice's voice
    /// rather than the failure's.
    private(set) var compositionNote: String?

    /// True from the moment a run starts until it ends. The one thing a caller's controls follow.
    private(set) var isCreating = false

    /// When a build line last reached [`creationLog`], which is what thins the build's stream to a
    /// readable cadence — see [`appendBuildLine`].
    private var lastBuildLogAt: Date?

    /// The structure key an ESP-IDF **application** carries. The one project type whose product is a
    /// *composition*, and so the one type this pipeline builds.
    nonisolated static let applicationStructure = "idf_application"

    // MARK: - Opening a composition

    /// **Open a `composition.spire`** and hold it for review — the design, without a design call.
    ///
    /// The parse and the six rules are the **core's** (`createProject/ParseComposition`), deliberately:
    /// a second YAML reader in Swift would be a second, drifting answer to what a composition is, and
    /// the rule that matters is that a file opened here is held to exactly what one on a project tree
    /// is. A file that does not parse, or does not hold together, is refused by name and nothing is
    /// written — the file is the thing to fix.
    ///
    /// Returns whether there is now something to review. An open is **a run of its own**, and it opens
    /// with where the design came from: the phases that follow are about a composition nobody designed
    /// in this process.
    @discardableResult
    func openComposition(bridge: SpireBridge, text: String, name: String) async -> Bool {
        failure = nil
        designWarning = nil
        recordsWarning = nil
        // A design opened from a file is one the file already holds; the note is about a *write*.
        compositionNote = nil
        creationLog = []
        let started = open("Opening \(name)…")
        let (design, spec, source, error) = await bridge.parseComposition(text: text, name: name)
        guard let design, let spec else {
            let why = error ?? "the composition came back empty"
            finish("Opening failed: \(why)", since: started, kind: .failed)
            failure = why
            return false
        }
        // The file's own justification is the goal the fill is handed: a composition states what it
        // is, and a form's answers — the usual goal — were never filled in.
        let justification = design.justification?.trimmingCharacters(in: .whitespacesAndNewlines)
        reviewed = Reviewed(
            design: design,
            spec: spec,
            source: source,
            composition: name,
            goal: (justification?.isEmpty == false) ? justification : nil
        )
        finish(
            "Opened: \(design.framework), \(design.units.count) unit(s), "
                + "\(design.componentsToWrite.count) to write",
            since: started
        )
        return true
    }

    /// Record a failure that happened before a run could start — a file that could not be read, or a
    /// panel that answered with something unopenable. Nothing was written, so this is the whole of what
    /// happened and it belongs both on screen and in the log.
    func reportOpenFailure(_ why: String) {
        failure = why
        appendLogLine(why, kind: .failed)
    }

    // MARK: - Composing one

    /// The file a composition lives in — for a compose asked for a design and given no tree, and for the
    /// answer to name when the door wrote nothing.
    nonisolated static let compositionFileName = "composition.spire"

    /// **Compose a design from a description** — the other door into a reviewed design, and the one that
    /// starts from prose instead of from a file a person already has.
    ///
    /// `createProject/ComposeApplication` reads the brief out of the description, puts the board's real
    /// facts in front of the model and holds the answer to the same parser and the same six rules a
    /// file on a tree is read with — so what comes back is a composition rather than a sketch of one,
    /// and the panel's contract is unchanged: what is reviewed is what gets scaffolded.
    ///
    /// `rootDir` is the tree the design belongs to, and naming it is what makes the composition
    /// **durable**: the door writes `composition.spire` where the file holds nothing but a design, and
    /// keeps a person's own file where they have edited it. Either way it says so, in
    /// [`compositionNote`] — a design that is *not* in the tree is a thing its owner has to know before
    /// they scaffold it, because the scaffold reads the tree.
    ///
    /// Returns whether there is now something to review — the same answer, in the same structure, as
    /// [`openComposition`], so a caller's two doors differ only in where the design came from.
    ///
    /// **The card no longer calls this.** Its describe step seeds the assistant instead
    /// (`SpireBridge.startApplicationCompose`), so the same door is reached with a board and a sentence
    /// in front of a model that can ask a question, and the card reads the written file back through
    /// [`reviewComposedDesign`]. This remains the *direct* path for a caller with no conversation, and it
    /// is what the tests drive; both go through the core's one `createProject/ComposeApplication`.
    @discardableResult
    func compose(
        bridge: SpireBridge,
        description: String,
        board: [String: Any],
        name: String?,
        libraryRoot: String?,
        rootDir: String?
    ) async -> Bool {
        failure = nil
        designWarning = nil
        recordsWarning = nil
        compositionNote = nil
        creationLog = []
        let started = open("Composing the design…")
        let (composed, error) = await bridge.composeApplication(
            description: description,
            board: board,
            name: name,
            libraryRoot: libraryRoot,
            rootDir: rootDir
        )
        guard let composed else {
            let why = error ?? "the composition came back empty"
            progress = nil
            finish("Composing failed: \(why)", since: started, kind: .failed)
            failure = why
            return false
        }
        finish(
            "Composed: \(composed.design.framework), \(composed.design.units.count) unit(s), "
                + "\(composed.design.componentsToWrite.count) to write",
            since: started
        )
        // **Where the design now lives, said out loud either way.** A composition the door wrote is the
        // one a scaffold — and the next session — reads. One it did not is a design this review holds
        // alone, and the note names the file a person has to edit for the two to agree.
        let file = composed.file
        let compositionName: String
        if let file, !file.path.trimmingCharacters(in: .whitespaces).isEmpty {
            compositionName = file.path
        } else {
            compositionName = Self.compositionFileName
        }
        if let file {
            compositionNote = file.written
                ? "Written to \(compositionName)"
                : (file.note ?? "\(compositionName) was not written — it holds an edit of a person's.")
            appendLogLine(compositionNote ?? "", kind: file.written ? .ok : .phase)
        }
        // The board's own remark about what it resolved — the `wiring` the review draws, in words.
        if let note = composed.note?.trimmingCharacters(in: .whitespacesAndNewlines), !note.isEmpty {
            appendLogLine(note, kind: .ok)
        }
        let justification = composed.design.justification?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        reviewed = Reviewed(
            design: composed.design,
            // The raw spec, untouched: the thing reviewed is the thing scaffolded.
            spec: composed.spec,
            source: composed.source,
            composition: compositionName,
            goal: (justification?.isEmpty == false) ? justification : nil
        )
        return true
    }

    /// **Read back the design the conversation just wrote** — the compose door's other end.
    ///
    /// The inline chat composes through the core's own door, so the composition lands in the tree's
    /// `composition.spire` and Swift never sees that turn's `spec`. That is the point of writing it:
    /// the file is the authority every later leg reads. But the review and *Scaffold in detail* still
    /// need the design **as the tree states it**, so this reads it back through the same two calls a
    /// panel's open uses — `project/applicationDesign` for the file, `ParseComposition` for the raw
    /// spec the scaffold is handed — rather than keeping a design that only ever lived in a reply.
    ///
    /// Returns whether there is now something to review. An undesigned tree answers `false` **with no
    /// failure**: the model may have asked a question instead of composing, and that question is the
    /// turn's own answer rather than an error of this read.
    @discardableResult
    func reviewComposedDesign(bridge: SpireBridge, root: String) async -> Bool {
        let found = await bridge.fetchApplicationDesign(root: root)
        guard let yaml = found.yaml, !yaml.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            if let error = found.error { failure = error }
            return false
        }
        // The tree names its file (`composition.spire`) rather than a path, because that is how it
        // states it; the review names the file where a person would open it.
        let name = found.file ?? Self.compositionFileName
        let path = name.hasPrefix("/") ? name : (root as NSString).appendingPathComponent(name)
        let (parsedDesign, spec, _, error) = await bridge.parseComposition(text: yaml, name: name)
        guard let spec else {
            failure = error ?? "the composition the conversation wrote could not be read"
            return false
        }
        guard let design = found.design ?? parsedDesign else {
            failure = error ?? "the composition the conversation wrote did not decode"
            return false
        }
        failure = nil
        designWarning = nil
        recordsWarning = nil
        creationLog = []
        let started = open("Reading the composition the conversation wrote…")
        let justification = design.justification?.trimmingCharacters(in: .whitespacesAndNewlines)
        reviewed = Reviewed(
            design: design,
            // The raw spec, untouched: the thing reviewed is the thing scaffolded.
            spec: spec,
            // The door the composition came through. The file is how it reached the tree, but the
            // decision behind it was the model's — that is what the scaffold records.
            source: Self.composedSource,
            composition: path,
            goal: (justification?.isEmpty == false) ? justification : nil
        )
        compositionNote = "Written to \(path)"
        appendLogLine(compositionNote ?? "", kind: .ok)
        finish(
            "Composed: \(design.framework), \(design.units.count) unit(s), "
                + "\(design.componentsToWrite.count) to write",
            since: started
        )
        return true
    }

    /// The door a **model-composed** design came through — `DesignSource::Model` on the core side.
    ///
    /// A composition the chat wrote into a tree is read back from the file, and a file names no door;
    /// this is the one the scaffold records, because the decision behind the composition was the
    /// model's.
    nonisolated static let composedSource = "model"

    /// **The review has no more step to offer.** A scaffold that reached its end put the design in
    /// the tree and wrote the units from it, so the card goes back to saying what the tree states.
    /// The log and the closing line stay — they are the account of the run.
    func endReview() {
        reviewed = nil
    }

    /// **The board payload** a compose is held against: `{board, chip, bsp}`, with the names a caller
    /// has none of left out rather than sent as empty strings.
    ///
    /// The omission is the point, and it is the core's own rule: a `chip` is required (it decides the
    /// build target, and a guess at it is a build that fails on hardware), while a board with no BSP is
    /// a real answer — Spire generates its own backend — rather than a missing one. A `bsp` of `""`
    /// would travel on to become a dependency key nobody validated.
    ///
    /// The card's conversation does not go through this: its seed states the catalogue entry field by
    /// field (`SpireBridge.applicationComposePrompt`), because the model writes the call itself. The rule
    /// stated above is still the one that seed follows — a board with no BSP sends no BSP — and the tests
    /// drive the payload here.
    nonisolated static func boardPayload(
        board: String,
        chip: String,
        bsp: String? = nil
    ) -> [String: Any] {
        var payload: [String: Any] = ["board": board, "chip": chip]
        if let bsp, !bsp.trimmingCharacters(in: .whitespaces).isEmpty { payload["bsp"] = bsp }
        return payload
    }

    /// Send a reviewed design back. A design is a proposal, not a commitment: opening another one is a
    /// first-class action rather than a cancel-and-start-over.
    func clearReview() {
        reviewed = nil
        failure = nil
        designWarning = nil
        recordsWarning = nil
        compositionNote = nil
        // A design sent back is not the file that was opened: the next one comes from a file, so what
        // that file carried is cleared with it.
        creationLog = []
        progress = nil
    }

    // MARK: - The log

    /// Open a phase: one line saying what is starting, and the clock it started on.
    ///
    /// Returns the start, which the caller hands back to [`finish`] so the phase's own duration lands
    /// on the line that closes it.
    @discardableResult
    func open(_ text: String) -> Date {
        appendLogLine(text, kind: .phase)
        progress = text
        return Date()
    }

    /// Close a phase: one line saying how it ended, and how long it took.
    func finish(_ text: String, since start: Date, kind: CreationLogLine.Kind = .done) {
        appendLogLine(text, kind: kind, elapsed: Date().timeIntervalSince(start))
    }

    /// Append one line, bounded.
    ///
    /// A repeated line is dropped: the build's consumer is called on every poll and the line it
    /// carries rarely changes between two of them, so an un-deduped log would be mostly one line
    /// repeated. The oldest lines fall off the front past [`logLimit`], because the newest are the
    /// ones worth the room.
    func appendLogLine(
        _ text: String,
        kind: CreationLogLine.Kind = .done,
        elapsed: TimeInterval? = nil
    ) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, creationLog.last?.text != trimmed else { return }
        creationLog.append(CreationLogLine(stamp: Date(), text: trimmed, elapsed: elapsed, kind: kind))
        if creationLog.count > Self.logLimit {
            creationLog.removeFirst(creationLog.count - Self.logLimit)
        }
    }

    /// A build line, thinned for the log: at most one every couple of seconds.
    ///
    /// The log is a phase story — scaffold, fill, verify, build — and a compile has something to say
    /// every fraction of a second, so transcribing the stream would push the phases that took the
    /// *model calls* off the top within one build. The streamed lines reach the log as a sample; the
    /// pinned line above it is the unthinned "right now", and the file log is the full record.
    func appendBuildLine(_ text: String) {
        let now = Date()
        if let last = lastBuildLogAt, now.timeIntervalSince(last) < 2 { return }
        lastBuildLogAt = now
        appendLogLine(text, kind: .ok)
    }

    // MARK: - The run

    /// **Create the project** — or, when `design` is one, *scaffold it in detail*.
    ///
    /// The two are one pipeline with one switch: a design decides whether the model legs run at all. An
    /// application scaffolded with no design is a skeleton on purpose — a blank `app_main` and no
    /// stated framework — and filling it from nothing would be inventing the design nobody asked for.
    /// An application scaffolded *from* a design is applied to its library, scaffolded with the spec
    /// that was approved, filled from that spec, checked against it, given its managed dependencies
    /// and built.
    ///
    /// `root` may already exist and already be an application: the scaffold never overwrites a
    /// composition the tree states (`idf_projects::design_for_scaffold`), so running this over the
    /// skeleton a creation just wrote is the *same* application being given its design, not a second
    /// one. That is what lets a pane offer "scaffold in detail" on an open project.
    func run(
        bridge: SpireBridge,
        root: String,
        projectName: String,
        structure: String,
        libraryRoot: String?,
        design: Reviewed?
    ) async -> Outcome {
        failure = nil
        // A run is its own report: any warning from a previous one is about a tree that is not this
        // one. The next scaffold says what *it* found, and the notice cannot outlive the attempt.
        designWarning = nil
        recordsWarning = nil
        isCreating = true
        // A run that came through a review keeps the log the review already started, so the whole
        // story reads in one place. A run with no design is its own story.
        if design == nil { creationLog = [] }
        reviewed = design
        progress = "Scaffolding…"
        let spec = design?.spec
        // The door the reviewed design came through, carried back with the spec it decided: the
        // scaffold records it as the decision behind the composition this run writes. `nil` (a design
        // the core did not name a door for) sends nothing, and the core records no decision rather
        // than a guessed one.
        let designSource = design?.source
        // The platform the scaffold and the build both run for: the **composition's** chip, which is
        // the only board there is — a composition states its own. One rule, so the scaffold's recorded
        // targets and the build's module cannot disagree.
        let scaffoldPlatforms = Self.buildPlatform(designChip: design?.design.board.chip)
            .map { [$0] } ?? []
        // The decision, written down. Two binaries can disagree about this — a run inside a process
        // launched before a fix was linked reads the old rule — and the only way to tell the two apart
        // from the logs is to state the inputs and what they resolved to.
        SpireBridge.logScaffold(Self.buildPlatformLogLine(designChip: design?.design.board.chip))
        // The goal the fill is handed: the composition's own `justification`, which is exactly the
        // sentence the file states about itself — or, for a composition that justifies nothing, a plain
        // instruction rather than an empty string: the fill is told *why* this application exists, and
        // "nothing said" is not a reason.
        let goal = design?.goal ?? "Fill the composition the reviewed design states."

        // **The design reaches the library first.** A stub the design asked for has to exist — with its
        // manifest, so the application's `REQUIRES` resolves — before the application's tree is written.
        // A library that could not take a component is reported, not swallowed: the application would
        // otherwise be scaffolded against a component nobody has.
        if let spec, let libraryRoot, !libraryRoot.isEmpty {
            let started = open("Applying the design to the library…")
            let (result, error) = await bridge.applyDesignedComponents(
                libraryRoot: libraryRoot,
                application: spec
            )
            if let error {
                finish("Library refused the design: \(error)", since: started, kind: .failed)
                return stop(error)
            }
            // **The design and the library disagree.** A component the design marks `existing` that the
            // library does not have comes back in `problems`, not `error`: the library directory is
            // written either way, and the scaffold that follows names the missing component in the
            // application's `REQUIRES` — so what *would* fail is the build, minutes later, on a raw CMake
            // line that never mentions the design. The answer was in hand before a file was written, so
            // the run stops on it here instead.
            let problems = (result?["problems"] as? [String]) ?? []
            if let disagreement = Self.designLibraryDisagreement(problems) {
                progress = nil
                finish(
                    "The library and the design disagree: \(problems.count) problem(s)",
                    since: started,
                    kind: .failed
                )
                return stop(disagreement)
            }
            finish("Library: \(Self.addedSummary(result))", since: started)
            if let next = result?["next"] as? String { progress = next }
        }

        // The structure routes everything: the config file, the build module and the build-system label
        // all follow from the key the row carried. The language never reaches an ESP-IDF project — both
        // types are "ESP-IDF", neither is "C++" — so "cpp" says what its files are, not what decides
        // anything.
        let scaffoldStarted = open("Scaffolding…")
        let scaffoldError = await bridge.scaffoldProject(
            buildSystem: "cpp",
            projectName: projectName,
            root: root,
            platforms: scaffoldPlatforms,
            structure: structure,
            embeddedRoot: libraryRoot,
            application: spec,
            designSource: designSource
        )
        if let scaffoldError {
            finish("Scaffold failed: \(scaffoldError)", since: scaffoldStarted, kind: .failed)
            return stop(scaffoldError)
        }
        finish("Scaffolded", since: scaffoldStarted)
        // **The core's own report, when the tree it wrote already stated a design.** Not a failure: the
        // tree's design is the one that decides — a design changes by editing `composition.spire` — and
        // every step below reads that same one, which is exactly what keeps the tree's `REQUIRES`, its
        // record and its composition from disagreeing. So the run carries on, nothing is undone and
        // nothing is re-run. What it is *not* is silent: the review showed the decomposition the core
        // just dropped, and a person handed a project built from a design they did not approve has been
        // told the wrong thing about their own project. The wording is the core's, shown verbatim,
        // because the rule is the core's.
        if let warning = bridge.scaffoldSpec?.designWarning {
            designWarning = warning
            appendLogLine(
                "This project already states its design in composition.spire — the design just "
                    + "reviewed was not applied",
                kind: .phase
            )
        }
        // **The other silence worth ending: a record the core could not read.** Same rule, same voice,
        // and the same reason for saying it rather than logging it — the scaffold writes the answer the
        // catalogue states, which for a component the catalogue does not describe is no answer at all,
        // and a requirement a person wrote is then missing from their build. The core names the
        // components, so its sentence is the log line as well as the notice.
        if let warning = bridge.scaffoldSpec?.recordsWarning {
            recordsWarning = warning
            appendLogLine(warning, kind: .phase)
        }

        // The **fill**: the model writes the composition into the tree that now exists, told the
        // decomposition, the framework and the components' own headers. Skipped when there is no design
        // to fill from — an application scaffolded without one is a blank `app_main` on purpose, and
        // filling it would be inventing the design nobody asked for.
        if spec != nil, let scaffold = bridge.scaffoldSpec {
            let fillStarted = open("Filling the composition…")
            let fill = await bridge.fillProject(
                goal: goal,
                root: root,
                spec: scaffold,
                libraryRoot: libraryRoot
            )
            guard let plan = fill.plan else {
                // The tree exists and is valid; what is missing is the composition. Naming the core's
                // own reason is why this stops rather than shrugs: "no plan" is equally true of an
                // unreachable server, a missing key and an undecodable answer, so on its own it can
                // tell a person only that something is wrong — never what. The project is still on disk
                // and still openable, which is the other true thing.
                let reason = fill.error ?? "the fill returned no plan"
                progress = nil
                finish("The fill failed: \(reason)", since: fillStarted, kind: .failed)
                return stop(
                    "The tree is scaffolded, but the fill could not write its composition: \(reason). "
                        + "The project is on disk; scaffold it in detail again when the model is available."
                )
            }
            // The plan's own `Build` step is the one step this pipeline does not take from the model.
            // The build directory does not exist until the build at the end makes it, so running the
            // step here fails on a tree that is otherwise perfect — a `✗` in the log for work that has
            // not happened yet. It is the same build, run later, on something to run it on.
            let (steps, deferredBuilds) = Self.writableSteps(from: plan.steps)
            finish("Filled: \(plan.steps.count) step(s) planned", since: fillStarted)
            if deferredBuilds > 0 {
                appendLogLine(
                    "Deferring \(deferredBuilds) build step(s) to the build at the end",
                    kind: .phase
                )
            }
            let writeStarted = open("Writing \(steps.count) step(s)…")
            let results = await bridge.executeCreationPlan(rootDir: root, steps: steps)
            let written = results.filter { $0.success }.count
            finish("\(written) of \(results.count) steps written", since: writeStarted)
            // One line per step, which is the visible answer to "did it do anything?" — the question a
            // silent success leaves open.
            for step in results {
                appendLogLine(
                    "\(step.success ? "✓" : "✗") \(step.message)",
                    kind: step.success ? .ok : .failed
                )
            }


            // **Did the composition land?** The fill is a model's answer, and a model can answer with a
            // *plausible* application instead of the reviewed one — a live run wrote one flat FreeRTOS
            // loop and its own sensor classes. That **compiles**, so nothing else catches it: the check
            // is structural, and a gap stops the pipeline here rather than building, finishing, and
            // handing over an application nobody designed.
            if let spec {
                let verifyStarted = open("Checking the tree against the design…")
                // The name the scaffold was handed travels with the check: the core files the design's
                // decision under *that*, and a fixed location means the folder is not the name.
                let (gaps, refill, error) = await bridge.verifyComposition(
                    root: root,
                    application: spec,
                    projectName: projectName
                )
                if let error {
                    progress = nil
                    finish("Could not check the tree: \(error)", since: verifyStarted, kind: .failed)
                    return stop(
                        "The tree was filled, but it could not be checked against the design: \(error)"
                    )
                }
                // **What the check repaired on its way to the verdict.** A refill writes files inside a
                // phase the log calls "Checking…", so every file it changed is named here: a tree that no
                // longer holds what the fill wrote, with nothing saying why, is the one thing a repair must
                // not leave behind. The paths come from the core — they are the only record of what a model
                // actually wrote.
                if let refill {
                    for path in refill.rewritten {
                        appendLogLine("Repaired \(path): \(refill.summary)", kind: .phase)
                    }
                    for path in refill.reverted {
                        appendLogLine(
                            "Put \(path) back: the rewrite did not clear a gap",
                            kind: .phase
                        )
                    }
                    if refill.rewritten.isEmpty, !refill.reverted.isEmpty {
                        appendLogLine("Refill: \(refill.summary)", kind: .phase)
                    }
                }
                if !gaps.isEmpty {
                    progress = nil
                    finish(
                        "Composition not finished: \(gaps.count) gap(s)",
                        since: verifyStarted,
                        kind: .failed
                    )
                    return stop(Self.unfinishedComposition(gaps: gaps, refill: refill))
                }
                finish(
                    refill.map { "Composition matches the design — \($0.summary)" }
                        ?? "Composition matches the design",
                    since: verifyStarted
                )
            }
            // **The managed dependencies, settled now that they can be.** The scaffold pinned the
            // board's BSP before the composition existed; a composition that reaches for no board
            // support — a sensor-only app whose display and touch are still stubs — would otherwise
            // build the board's whole peripheral stack and dead-strip every byte of it. The composition
            // is written, so the pin is answered from it, and the first build is the framework and the
            // library rather than that stack.
            if let spec {
                let depsStarted = open("Settling the managed dependencies…")
                let (dependencies, error) = await bridge.finalizeApplicationManifest(
                    root: root,
                    application: spec
                )
                if let error {
                    progress = nil
                    finish(
                        "Could not settle the dependencies: \(error)",
                        since: depsStarted,
                        kind: .failed
                    )
                    return stop(
                        "The tree was filled, but its managed dependencies could not be settled: \(error)"
                    )
                }
                finish(
                    dependencies.isEmpty
                        ? "Managed dependencies: none — nothing beyond the framework is pulled"
                        : "Managed dependencies: " + dependencies.joined(separator: ", "),
                    since: depsStarted
                )
                // The note the first build shows is written from *this* answer, not the scaffold's
                // guess: a build that pinned nothing managed is the framework alone, and saying "this
                // board's BSP" about it would be wrong.
                firstBuildNote = Self.firstBuildNote(dependencies: dependencies)
            }
            // And it is **built**, where this machine can. The loop's product claim is that a designed,
            // applied, scaffolded, filled application builds; a person who is handed a tree nobody
            // compiled has been handed a question, not an application. The verify is the caller's — it
            // owns the toolchain — which is why it happens here and not in the core.
            await buildAndRepair(bridge: bridge, root: root, spec: scaffold, chip: design?.design.board.chip)
        }

        isCreating = false
        // **A build that failed keeps whatever is showing it.** [`buildAndRepair`] documents that a
        // project which does not build stays in front of its owner, and the failure it wrote is the
        // whole point of that: dismissing discarded the message the instant it was written, which is
        // how a run whose build failed "produced errors" nobody got to read. `failure` is set only on
        // the failure paths, so a nil here is a real success.
        return failure == nil ? .created : .stopped
    }

    /// Say what stopped the run and hand the caller the answer that keeps it on screen.
    ///
    /// Every stop is `failure` **and** `stopped`, together: a caller that showed the message but
    /// dismissed the view would throw away the one text that names the cause.
    private func stop(_ why: String) -> Outcome {
        failure = why
        isCreating = false
        return .stopped
    }

    /// Build the application, and put a failing build **back to the model** — twice at most.
    ///
    /// The build goes through the app's own build path, so it is the same build the dashboard runs,
    /// routed to the same module by the board the design named. The repair is the core's
    /// (`createProject/RepairFromBuild`): the compiler's own lines in, whole-file rewrites out, guarded
    /// by the scaffold's fill roots — and those rewrites are executed by the same `ExecutePlan` every
    /// other step goes through, so the structural guard applies to them too.
    ///
    /// Two passes, because errors cascade: a syntax error hides every type error in the file it broke,
    /// so the first pass fixes what the compiler could see and the second fixes what it could see after
    /// that. A pass that proposes nothing ends the loop, because asking the same question about the
    /// same log is a loop with no exit. What is left over is reported and the view **stays** — a
    /// project that does not build is a fact its owner needs, not a detail to discover later.
    private func buildAndRepair(
        bridge: SpireBridge,
        root: String,
        spec: ScaffoldSpec,
        chip: String?
    ) async {
        // The platform the **composition** names — see [`buildPlatform`]. No platform sends a
        // `CMakeLists.txt` tree to the CMake module (`cmake --build build`) instead of the ESP-IDF one
        // (`idf.py build`), which is the wrong command for a tree that has never been configured.
        let platform = Self.buildPlatform(designChip: chip)
        let service = bridge.makeBuildService()
        lastBuildLogAt = nil

        // **The build is watched.** A first build compiles the ESP-IDF framework — and whatever the
        // finalized manifest pinned with it — from source, and a view whose only word for those
        // minutes is "Building…" is indistinguishable from one that has hung. This is the same live
        // stream the dashboard's Build panel consumes; it is started here and stopped before this
        // returns, so the dashboard is never left competing for build notifications with a pipeline
        // that has already finished.
        await service.startEventConsumer { [weak self] lines in
            guard let last = lines.last(where: {
                !$0.line.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            }) else { return }
            Task { @MainActor in
                guard let self else { return }
                let bounded = Self.shortBuildLine(last.line)
                self.liveBuildLine = bounded
                // The build's own lines go in the log too, thinned: the pinned line above is the
                // unthinned "right now", and this is the sample that leaves the phases legible.
                self.appendBuildLine(bounded)
            }
        }
        await runBuildPasses(bridge: bridge, root: root, spec: spec, platform: platform, service: service)
        await service.stopEventConsumer()
        liveBuildLine = nil
        firstBuild = false
        firstBuildNote = nil
    }


    /// The build/repair loop itself, split from [`buildAndRepair`] so the event consumer that feeds
    /// the live line is started before the first build and stopped after the last. A `defer` cannot
    /// await, and a consumer outliving the pipeline would steal the dashboard's build events.
    private func runBuildPasses(
        bridge: SpireBridge,
        root: String,
        spec: ScaffoldSpec,
        platform: String?,
        service: BuildService
    ) async {
        // The last failed build's own text, kept past the loop so the give-up path can carry it to the
        // log: the view's copy of it is capped, and the log is where the whole thing goes.
        var lastBuildOutput = ""
        for pass in 0...2 {
            // The note about *why* the build is slow is shown only for the build that pays for it;
            // cleared as soon as the build returns.
            firstBuild = pass == 0
            let started = open(pass == 0 ? "Building…" : "Building after repair \(pass)…")
            let result = try? await service.runTool(
                "build_build",
                path: root,
                language: "cpp",
                platform: platform
            )
            firstBuild = false
            let output = result?.output ?? ""
            // What the toolchain actually said, preferring its output over the runner's summary — the
            // same choice the repair gets a few lines down.
            lastBuildOutput = output.isEmpty ? (result?.error ?? "") : output
            if result?.success == true {
                let done = pass == 0 ? "Built ✓" : "Built ✓ after \(pass) repair pass(es)"
                finish(done, since: started)
                appendLogLine("built: \(result?.command ?? "build_build")")
                progress = done
                return
            }

            // The build failed. `output` is the compiler's own text, and the repair wants all of it.
            finish("Build failed", since: started, kind: .failed)
            let repairStarted = open("Repairing from the build's errors…")
            let (repair, error) = await bridge.repairProject(
                root: root,
                diagnostics: output.isEmpty ? (result?.error ?? "") : output,
                spec: spec
            )
            guard let repair else {
                finish(
                    "The repair could not run: \(error ?? "unknown")",
                    since: repairStarted,
                    kind: .failed
                )
                failBuild(
                    "The project is created but does not build, and the repair could not run: "
                        + (error ?? "unknown")
                        + (BuildEnvironmentHint.forFailure(output: output, error: error)
                            .map { "\n\n\($0)" } ?? ""),
                    output: output
                )
                return
            }
            finish("Repair \(pass + 1): \(repair.summary)", since: repairStarted)
            guard repair.hasWork else {
                // **A build can fail before the compiler.** A manifest the component manager cannot
                // resolve produces output with no `error:` line in it, so the repair finds nothing to
                // rewrite — correctly. With no diagnostic to blame, the build's own output is what to
                // show, because the alternative names a cause and prints nothing.
                let why: String
                if repair.diagnostics == 0 {
                    let said = output.isEmpty ? (result?.error ?? "no output") : output
                    why = "The project is created but does not build, and it failed before the "
                        + "compiler — the build's own output is:\n\n\(said.suffix(2000))"
                } else {
                    why = "The project is created but does not build — the compiler's errors are in "
                        + "files this repair may not rewrite (the scaffold's own, or the library's). "
                        + repair.unrepaired.prefix(3).joined(separator: "\n")
                }
                failBuild(
                    why
                        + (BuildEnvironmentHint.forFailure(output: output, error: result?.error)
                            .map { "\n\n\($0)" } ?? ""),
                    output: output
                )
                return
            }
            let applied = await bridge.executeCreationPlan(rootDir: root, steps: repair.steps)
            let written = applied.filter { $0.success }.count
            appendLogLine("Repair \(pass + 1): \(written) of \(applied.count) rewrites written")
        }

        appendLogLine("Still does not build after two repair passes", kind: .failed)
        failBuild(
            "The project is created but still does not build after two repair passes. Its errors "
                + "are on the dashboard, where the reviewed fix flow can take them.",
            output: lastBuildOutput
        )
    }


    /// Set the failure the view shows **and** write it where it outlives the view.
    ///
    /// The two have different lifetimes and both matter: `failure` lives exactly as long as the view,
    /// and the log does not. A build that fails on this machine's own environment — no ESP-IDF in it,
    /// so `idf.py` is not there to run — is what makes the difference plain: the message is the only
    /// thing that names the fix, and it is often read *after* the run, out of the log. Every build
    /// failure goes through here, so no path can set the message and skip the record.
    private func failBuild(_ message: String, output: String = "") {
        progress = nil
        failure = message
        isCreating = false
        SpireBridge.logScaffold(Self.buildFailureLogLine(message: message, buildOutput: output))
    }

    // MARK: - Rules, as pure functions

    /// **The message a run stops on when the check still answers gaps** — with what the repair already
    /// tried, when it tried anything.
    ///
    /// The two wordings are different facts for the person reading them. Spire now attempts the file's own
    /// edit before it hands over a line number, so a message that said "fix them" for a gap it *failed* to
    /// fix would read as though nothing had been attempted — and the count it names is the honest one:
    /// `rounds` model turns, and what they left. Pure, so both wordings are pinned without a view.
    nonisolated static func unfinishedComposition(
        gaps: [String],
        refill: CompositionRefill?
    ) -> String {
        var text = "The tree was filled, but the composition is not finished:\n• "
            + gaps.joined(separator: "\n• ")
        if let refill, refill.rounds > 0 {
            text += "\n\nSpire asked the model to rewrite the file each gap names: \(refill.summary)."
            if !refill.unrepaired.isEmpty {
                text += " \(refill.unrepaired.count) gap(s) name no file a repair may write."
            }
        }
        text += "\n\nEach gap names the file and the line it is on, and every one is a line of `main/`: "
            + "a bus handle is the value the bus's open-and-add call returned, and a handle a published "
            + "component does not have is a line to delete. Fix them, then check the tree again."
        return text
    }

    /// `2 added, 3 already there` — what applying the design did to the library.
    nonisolated static func addedSummary(_ result: [String: Any]?) -> String {
        let added = (result?["added"] as? [[String: Any]])?.count ?? 0
        let present = (result?["present"] as? [Any])?.count ?? 0
        let errors = (result?["errors"] as? [[String: Any]])?.count ?? 0
        var text = "\(added) added, \(present) already there"
        if errors > 0 { text += ", \(errors) refused" }
        return text
    }

    /// The scaffold-log entry for a failed build: the view's message, then the build's own text.
    ///
    /// Both, because they answer different questions — *what happened*, in the message (with the
    /// environment hint when the failure is the app's own environment), and *what the toolchain
    /// actually said*, in the output, which only some failures carry in their message. Capped,
    /// because a first ESP-IDF build can fail with thousands of lines and this file is read by a
    /// person.
    nonisolated static func buildFailureLogLine(message: String, buildOutput: String = "") -> String {
        var line = "createProject/Build FAILED: \(message)"
        let output = buildOutput.trimmingCharacters(in: .whitespacesAndNewlines)
        if !output.isEmpty {
            line += "\n  build output (last 4000 chars):\n\(output.suffix(4000))"
        }
        return line
    }


    /// Whether a caller may hand the person over to the project once the build/repair loop has
    /// finished.
    ///
    /// Only a build that **succeeded** hands the person over. A failure sets [`failure`], and the
    /// contract [`buildAndRepair`] documents is that a project which does not build stays in front of
    /// its owner — closing there is how the one message naming the cause got thrown away the moment
    /// it was written.
    nonisolated static func canCloseAfterBuild(failure: String?) -> Bool {
        failure == nil
    }

    /// The chip both the scaffold and the build run for: the **composition's**.
    ///
    /// The composition is the authority and it is the only one there is: it states its own board, so
    /// there is no picker to fall back on. A chip it does not name is no chip at all — and no platform
    /// routes a `CMakeLists.txt` tree to the CMake module (`cmake --build build`) rather than the
    /// ESP-IDF one (`idf.py build`), the wrong command for a tree that has never been configured,
    /// which is how a real ESP-IDF project failed with "`build` is not a directory".
    ///
    /// `nil` when the composition names no chip — a host build, which is what a scaffold without a
    /// board means.
    ///
    /// Not `private`: the rule is pure and it is pinned by a test.
    nonisolated static func buildPlatform(designChip: String?) -> String? {
        let chip = designChip ?? ""
        return chip.isEmpty ? nil : chip
    }

    /// The one-line record of the platform decision, for `spire-scaffold.log`: the input and what it
    /// resolved to.
    ///
    /// It exists because a run can happen inside a process launched *before* a fix was linked, and the
    /// only thing that tells that apart from a broken rule is the input written down. A line reading
    /// `design.chip=nil -> nil` for a composition whose tree names a chip means the binary is stale,
    /// not that [`buildPlatform`] chose wrong.
    ///
    /// Not `private`: the line is a pure function of the chip and it is pinned by a test.
    nonisolated static func buildPlatformLogLine(designChip: String?) -> String {
        let chip = buildPlatform(designChip: designChip)
        let platforms = chip.map { [$0] } ?? []
        return "ApplicationAuthoring.run() platform: design.chip=\(designChip ?? "nil") "
            + "-> \(chip ?? "nil") platforms=\(platforms)"
    }

    /// **The design and the library disagree**, stated as it should be shown — or `nil` when they
    /// agree.
    ///
    /// `idf_apply_design` reports a component the design marks `existing` that the library does not
    /// have in `problems`, not `error`: it still writes the components it *can* write, and the scaffold
    /// that follows names the missing one in the application's `REQUIRES`. So what would fail is the
    /// build, a minute later, on `Failed to resolve component 'moving_average' required by component
    /// 'main'` — a symptom that names neither the design nor the fix. The core's own words are the
    /// actionable half ("the design says the library already has `moving_average` and it does not — add
    /// it … or design it out"), so they are kept, and the run stops before a file is written.
    ///
    /// Not `private`: the rule is pure and it is pinned by a test.
    nonisolated static func designLibraryDisagreement(_ problems: [String]) -> String? {
        guard !problems.isEmpty else { return nil }
        return "The reviewed design and the component library disagree:\n• "
            + problems.joined(separator: "\n• ")
            + "\n\nFix the composition or the library and scaffold it again — an application "
            + "scaffolded against a component nobody has cannot build."
    }


    /// Split the fill's plan into the steps that get written and the build steps it defers.
    ///
    /// The model tends to end its plan with a `Build` step, and that is the one step this pipeline does
    /// not take from it: the build directory does not exist until the build at the end of [`run`] makes
    /// it, so running the step early fails on a tree that is otherwise perfect — a `✗` in the log for
    /// work that has not happened yet. The deferred count lets the log say so rather than dropping a
    /// step in silence.
    ///
    /// Not `private`: the rule is pure and it is pinned by a test.
    nonisolated static func writableSteps(from steps: [CreationStep]) -> (writes: [CreationStep], deferredBuilds: Int) {
        let writes = steps.filter { $0.stepType != .build }
        return (writes, steps.count - writes.count)
    }

    /// One build line, bounded to something a caption can hold. Compiler lines are long — a
    /// managed-component path, an error, and the code context — and the caption shows the tail.
    /// Bounding it is about not holding a megabyte of log in view state, not about what is shown.
    /// Not `private`: the bound is a pure rule of the string, and it is pinned by a test.
    nonisolated static func shortBuildLine(_ line: String) -> String {
        let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.count <= 160 ? trimmed : "…" + String(trimmed.suffix(159))
    }

    /// `0.4s`, `12s`, `1m 15s` — how long a phase took.
    ///
    /// Sub-ten-second phases keep a decimal, because the phases worth telling apart here are a *fast*
    /// one (the scaffold) and a slow one (a build), and `0s` for a scaffold that did happen reads as
    /// "nothing happened". Nothing is rounded down to zero: the smallest answer is `0.0s`.
    nonisolated static func durationText(_ seconds: TimeInterval) -> String {
        let whole = Int(max(0, seconds).rounded())
        if whole < 10 { return String(format: "%.1fs", max(0, seconds)) }
        if whole < 60 { return "\(whole)s" }
        let minutes = whole / 60
        let remainder = whole % 60
        return remainder == 0 ? "\(minutes)m" : "\(minutes)m \(remainder)s"
    }

    /// `14:09:37` — the wall-clock stamp a log line carries.
    ///
    /// Fixed and locale-independent, because a log is read next to other logs (and next to the file
    /// log), and built per call rather than from a shared formatter, because a creation writes a
    /// handful of lines and a shared `DateFormatter` is not safe to use from several actors.
    nonisolated static func logStamp(_ date: Date, timeZone: TimeZone = .current) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "HH:mm:ss"
        formatter.timeZone = timeZone
        return formatter.string(from: date)
    }

    /// Why the first build is slow, said in terms of what the finalized manifest actually pinned.
    ///
    /// It used to be one sentence about "the ESP-IDF framework and this board's BSP", which was true of
    /// the scaffold's guess and is not true of every composition: a sensor-only application whose
    /// display and touch are still stubs pins **nothing** managed once the manifest is settled, and its
    /// first build is the framework alone. Naming a BSP that build never pulled is the kind of note a
    /// person stops believing. The dependency list is the answer, so the note is a function of it —
    /// and a pure one, so it is pinned by a test.
    nonisolated static func firstBuildNote(dependencies: [String]) -> String {
        if dependencies.isEmpty {
            return "A first build compiles the ESP-IDF framework from source, so it can take a minute "
                + "or two. Later builds reuse that work and finish in seconds."
        }
        return "A first build compiles the ESP-IDF framework and the \(dependencies.count) managed "
            + "component\(dependencies.count == 1 ? "" : "s") this composition names — a board's BSP "
            + "brings its whole peripheral stack with it — from source, so it can take a few minutes. "
            + "Later builds reuse that work and finish in seconds."
    }
}

