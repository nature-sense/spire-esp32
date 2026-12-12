import SwiftUI
import AppKit

/// Opens the composition viewer as its own floating dialog, the way the fix
/// panels are opened.
///
/// It is **not** a `.sheet`: this pane already carries a sheet of its own, and SwiftUI honours only one
/// sheet per view — a second one attached to the same view is silently dropped, which is why an opening
/// that presented it as a sheet did nothing. A design is a document beside the work, and a window is the
/// honest structure for one that is edited: it can be moved out of the way of the code it is written from.
enum CompositionViewerPortal {
    private static var windows: [NSWindow] = []

    /// `onSaved` runs after an edit lands in the tree, so the pane that owns the tree can re-read the
    /// design it now states — a skeleton that has just been given its composition must stop saying it
    /// has none.
    @MainActor static func open(
        bridge: SpireBridge,
        theme: AppTheme,
        root: String,
        onSaved: (() -> Void)? = nil
    ) {
        let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 840),
                         styleMask: [.titled, .closable, .resizable, .miniaturizable],
                         backing: .buffered, defer: false)
        w.title = "Application design"; w.isReleasedWhenClosed = false
        let view = CompositionViewer(root: root, onSaved: onSaved)
            .environment(bridge)
            .environment(theme)
        w.contentViewController = NSHostingController(rootView: view)
        w.setContentSize(NSSize(width: 760, height: 840))
        if let m = NSApp.mainWindow?.frame {
            w.setFrameOrigin(NSPoint(x: m.midX - 380, y: m.midY - 420))
        } else {
            w.center()
        }
        w.makeKeyAndOrderFront(nil); NSApp.activate(ignoringOtherApps: true)
        windows.append(w)
        NotificationCenter.default.addObserver(forName: NSWindow.willCloseNotification, object: w, queue: .main) { _ in
            windows.removeAll { $0 === w }
        }
    }
}

/// **What the application is made of** — the reviewed design an ESP-IDF application states, **edited
/// where it is read**.
///
/// An application's units are *written from* the design the tree states (`ComponentDetailView`'s
/// Write), so the architecture the code comes from is worth seeing beside the components that make it
/// up, and worth changing in the same place: a design changes by editing `composition.spire`, which used
/// to mean a text editor and a round trip through `createProject/ParseComposition`.
///
/// So the text is a **TextEditor**, and the loop is a gesture. Every keystroke is checked against the
/// core's own parser and its six rules (`createProject/ParseComposition`), after a short pause; a text
/// that does not hold together is refused **beside the box**, in the core's own words, with every broken
/// rule at once. Nothing here re-implements a rule — that is the point of the panel calling the door a
/// file on a tree is read with, and it is why the refusal a person reads while typing is exactly the one
/// the save would hit.
///
/// *Save* is the write (`createProject/SaveComposition`), offered only for a text that has just been
/// checked and holds together: the core checks again before it writes, so a save can never leave a
/// `composition.spire` the next leg refuses. The text is written **as typed** — a comment in it is the
/// file's own, which is why this door, not the compose door, is the one that keeps every byte. The
/// record beside the file follows it (`SPIRE.application.json`), so the tree's statements of its design
/// stay in agreement.
///
/// Beneath the editor the design the text states is drawn by the same `DesignReviewView` the wizard
/// approves a design with, because it is the same design.
struct CompositionViewer: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    let root: String
    /// Called after a save lands in the tree.
    var onSaved: (() -> Void)? = nil

    // MARK: - The text

    /// What the editor holds — the composition, editable.
    @State private var text = ""
    /// What the file holds, for *Revert* and for knowing whether there is anything to save.
    @State private var saved = ""
    /// Whether the tree's design is in `composition.spire`. A tree that predates the composition keeps
    /// it in `SPIRE.application.json`; the render of that record is what the editor shows, and saving it
    /// writes the file the record is supposed to follow.
    @State private var fileHoldsText = false

    // MARK: - What the core said about it

    /// The design the last checked text states. The review beneath the editor draws this.
    @State private var design: ApplicationDesign?
    /// The text [`design`] describes — so the review is never of a text the editor no longer holds.
    @State private var checkedFor: String?
    /// The core's refusal of [`checkedFor`], or `nil` when it held together.
    @State private var problem: String?
    @State private var checking = false
    @State private var saving = false
    /// What the last save did, in the core's words or this panel's.
    @State private var note: String?

    @State private var loading = true
    @State private var failure: String?

    /// The name a refusal uses for the file being edited.
    private static let fileName = ApplicationAuthoring.compositionFileName

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            heading

            if loading {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Reading the design…").font(.appSmall).foregroundStyle(theme.textSecondary)
                }
            } else if let failure {
                Text(failure).font(.appSmall).foregroundStyle(.red).textSelection(.enabled)
            } else if design == nil, text.isEmpty {
                Text("No design yet. Nothing in this tree states a composition, so there is no design the "
                     + "units are written from — the application has not been designed.")
                    .font(.appSmall)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                editor
                // The reading only exists for a text the core has just accepted — a divider over
                // nothing would say a section is missing rather than refused.
                if isChecked {
                    Divider()
                    review
                }
            }
        }
        .padding(20)
        .frame(minWidth: 560, minHeight: 500, alignment: .topLeading)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.background)
        .task { await load() }
        // **The loop.** A keystroke cancels the check before it, so only the text a person stopped
        // typing is ever sent: the door is cheap, but one call per character would be one per character,
        // and the pause is what makes a refusal read as a finding rather than as a race.
        .task(id: text) { await recheck() }
    }

    private var heading: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Application design").font(.appTitle3.weight(.semibold))
            Text("The composition this application is written from. Edits are checked against the "
                 + "core's own rules as you type, and saved — with the record beside the file — only "
                 + "when they hold together.")
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    // MARK: - The editor

    private var editor: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if checking || saving {
                    ProgressView().controlSize(.small)
                }
                Text(stateText)
                    .font(.appMicro)
                    .foregroundStyle(stateColor)
                Spacer(minLength: 0)
                if dirty, !saving {
                    Text("edited")
                        .font(.appMicro)
                        .foregroundStyle(theme.textTertiary)
                }
            }

            TextEditor(text: $text)
                .font(.appBody.monospaced())
                .scrollContentBackground(.hidden)
                .fieldWell()
                .frame(height: 300)
                .disabled(saving)

            HStack(spacing: 8) {
                Button("Revert") { text = saved }
                    .buttonStyle(QuietButtonStyle())
                    .disabled(!dirty || saving)
                    .help("Put the file's own text back")
                Button {
                    save()
                } label: {
                    Label("Save to \(Self.fileName)", systemImage: "square.and.arrow.down")
                        .font(.appSmall)
                }
                .buttonStyle(PrimaryButtonStyle(theme: theme))
                .disabled(!canSave)
                .help("Write this text into the tree — only if it holds together")
                Spacer(minLength: 0)
            }

            Text(saveHint)
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .fixedSize(horizontal: false, vertical: true)

            if let note {
                Text(note)
                    .font(.appMicro)
                    .foregroundStyle(theme.textSecondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if let problem {
                Text(problem)
                    .font(.appSmall)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    /// One line for what the text is right now — the answer before a person reads the refusal below it.
    private var stateText: String {
        if saving { return "Saving…" }
        if checking { return "Checking the text against the core's rules…" }
        if problem != nil {
            return "The text does not hold together, so it cannot be saved yet."
        }
        guard isChecked, let design else { return "Not checked yet." }
        return "Checked: \(design.framework), \(design.units.count) unit(s), "
            + "\(design.componentsToWrite.count) to write"
    }

    private var stateColor: Color {
        if problem != nil { return .red }
        return isChecked ? theme.textSecondary : theme.textTertiary
    }

    private var saveHint: String {
        if !fileHoldsText {
            return "This tree states its design in `\(Self.recordFile)` — the render above is that "
                + "record's. Saving writes `\(Self.fileName)` beside it, and the record follows the file: "
                + "the composition is what a scaffold and the next session read."
        }
        if dirty {
            return "Saving writes this text into `\(Self.fileName)` as it stands — comments and all — "
                + "and the record beside it follows. Only a design that holds together can land."
        }
        return "The file holds this text. Editing it here changes the design the units are written "
            + "from; Save is the write, and it is offered only while the text holds together."
    }

    /// The record beside the composition, named because a tree without a composition keeps its design
    /// there and the panel has to say so rather than claim a file that does not exist.
    private static let recordFile = "SPIRE.application.json"

    /// Whether the review below is of *this* text: a design is shown only for a text the core has just
    /// read, never for a stale one or a refusal.
    private var isChecked: Bool {
        checkedFor == text && problem == nil && design != nil
    }

    private var dirty: Bool { text != saved }

    private var canSave: Bool {
        !saving && isChecked && (dirty || !fileHoldsText)
    }

    // MARK: - What the text states

    /// The design, drawn by the same review the wizard approves one with — beneath the editor, so the
    /// reading follows the text as it is checked. Nothing is drawn while the text is refused: there is no
    /// design to show for a text that is not one, and showing the last that held would describe a file
    /// that no longer exists.
    @ViewBuilder private var review: some View {
        if isChecked, let design {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(dirty ? "What the text states (not saved)" : "What the text states")
                ScrollView {
                    DesignReviewView(design: design)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    // MARK: - The reads and the write

    private func load() async {
        let found = await bridge.fetchApplicationDesign(root: root)
        await MainActor.run {
            failure = found.error
            if let yaml = found.yaml {
                text = yaml
                saved = yaml
                // The load *is* a reading of this text, so it is not checked again on appearance.
                checkedFor = yaml
            }
            fileHoldsText = found.file == Self.fileName
            design = found.design
            problem = nil
            loading = false
        }
    }

    /// Check the text as it stands, after the pause that makes typing a reading rather than a race.
    ///
    /// The check is the core's: `createProject/ParseComposition` is the same parser and the same six rules
    /// the scaffold reads a file with, so a text refused here is refused there, and one accepted here is
    /// one a save can land. Nothing about YAML, a bus or a unit is decided in Swift.
    private func recheck() async {
        let submitted = text
        guard !submitted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        guard submitted != checkedFor else { return }
        await MainActor.run { checking = true }
        try? await Task.sleep(for: .milliseconds(450))
        // A newer keystroke owns the answer; this one's question is no longer the file.
        if Task.isCancelled { return }
        let (checked, _, _, error) = await bridge.parseComposition(
            text: submitted,
            name: Self.fileName
        )
        await MainActor.run {
            checking = false
            // The text moved on while the core was reading: its own check is the one that counts.
            guard text == submitted else { return }
            checkedFor = submitted
            design = checked
            problem = error
        }
    }

    /// Write the text into the tree — the core holds it to the same rules again first, so this lands a
    /// save only for a design that holds, whatever the box says.
    private func save() {
        guard canSave else { return }
        let submitted = text
        saving = true
        note = nil
        Task {
            let (savedDesign, _, file, error) = await bridge.saveComposition(root: root, text: submitted)
            await MainActor.run {
                saving = false
                if let error {
                    // The core refused it: its words are the answer, and the refusal belongs to this
                    // text rather than to whatever the editor holds by now.
                    problem = error
                    checkedFor = submitted
                    return
                }
                saved = submitted
                fileHoldsText = true
                let name = file.map { ($0.path as NSString).lastPathComponent } ?? Self.fileName
                note = file?.note ?? "Saved to \(name)"
                // The text is the file's now; the review refreshes only while it is still the text in
                // the box — a person who kept typing has a check of their own on the way.
                if text == submitted {
                    design = savedDesign
                    checkedFor = submitted
                    problem = nil
                }
                onSaved?()
            }
        }
    }
}
