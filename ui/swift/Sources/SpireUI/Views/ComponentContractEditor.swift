import SwiftUI

/// The **contract** card of the component pane: the record's own words, editable where they are read.
///
/// The pane used to describe the record and offer exactly one way to change the *code*: the box. That
/// left the contract itself — the fill prose every Write starts from, the invariants, the capabilities
/// it provides, the device its facts come from — reachable only by a model calling
/// `idf_component_spec`. A person who could see the prose was wrong had to ask a fill to change a
/// contract a fill only reads.
///
/// So the card is collapsed until it is needed and opens onto the same fields the revision takes,
/// seeded from the record rather than from an empty box: what is shown beside it is what is edited.
/// Saving revises the **record**, not the code — the kind and the name cannot move here (they decide
/// the skeleton and the directory), the facts are left to the corpus, and the next Write starts from
/// whatever is saved.
///
/// The device is a driver's, so only a driver is asked for it; a library with a bus field would be a
/// bus it does not have. For a driver the three are stated **together**, which is what makes an empty
/// part mean "no device" rather than "leave it as it was". The bus is whatever word the record was
/// handed — the shipped `sd_card` sits on `sdmmc` — so the picker offers the recorded word beside the
/// three it names, rather than opening with no segment selected.
struct ComponentContractEditor: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    let root: String
    let component: String
    /// The component's kind as its own `CMakeLists.txt` states it — what decides whether a device is
    /// part of the contract at all.
    let kind: String
    /// What the graph said when the pane read it. The fields start from this, and `nil` (a read still
    /// in flight) keeps the card shut: there is nothing truthful to seed it from yet.
    let reading: ComponentSpecReading?
    /// Called after the core answered, with one line saying what happened — the pane reports it the
    /// way it reports a fill, and re-reads the record it now shows.
    let answered: (String) -> Void

    @State private var editing = false
    @State private var prose = ""
    @State private var invariants = ""
    @State private var roles = ""
    @State private var part = ""
    @State private var bus = "i2c"
    @State private var address = ""
    @State private var running = false
    @State private var failure: String?

    private var isDriver: Bool { kind == "driver" }

    /// The spec the pane read, if any — the record the fields are seeded from.
    private var spec: ComponentSpec? { reading?.spec }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                SectionHeading("Contract")
                Spacer(minLength: 0)
                if !editing {
                    Button {
                        begin()
                    } label: {
                        Label("Edit contract", systemImage: "pencil")
                    }
                    .buttonStyle(QuietButtonStyle())
                    .disabled(running || spec == nil)
                    .help("Revise what the record says: the prose every write starts from, the "
                          + "invariants it must always hold, the capabilities it provides and — for "
                          + "a driver — the device it drives")
                }
            }

            if editing {
                fields
                if let failure {
                    Text(failure)
                        .font(.appSmall)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                        .lineLimit(12)
                        .fixedSize(horizontal: false, vertical: true)
                }
                HStack(spacing: 8) {
                    if running {
                        ProgressView().controlSize(.small)
                        Text("Saving \(component)'s contract…")
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                    }
                    Spacer(minLength: 0)
                    Button("Cancel") {
                        editing = false
                        failure = nil
                    }
                    .keyboardShortcut(.cancelAction)
                    .disabled(running)
                    Button("Save contract") { save() }
                        .keyboardShortcut(.defaultAction)
                        .disabled(running)
                }
                .font(.appSmall)
            } else {
                Text(collapsedNote)
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    /// What the card says while it is shut: whether the record has words of its own, and what reading
    /// or writing them means — in the terms of the thing beside it, which is the code.
    private var collapsedNote: String {
        guard let reading else {
            // This card is only shown for a component that states a kind, so no reading means the
            // read has not answered yet — not that the manifest states no kind, which is a different
            // component's situation and has its own note in the pane.
            return "Reading the record — the fields open on what it says."
        }
        guard let spec = reading.spec else {
            return "This component states a kind, but reading its record came back with nothing to "
                 + "seed the fields from. Re-open the pane to read it again."
        }
        if spec.hasContract {
            return "The record's own words: the fill prose a Write starts from, what it must always "
                 + "hold, the capabilities it provides and the device its facts come from. Revising "
                 + "them changes the record only — the code is what Write changes."
        }
        return "Nothing is recorded beyond what the tree states. Stating the prose, the invariants "
             + "and the device is what a Write starts from; the code is still what Write changes."
    }

    // MARK: - The fields

    private var fields: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("What it should become")
                TextEditor(text: $prose)
                    .font(.appBody.monospaced())
                    .frame(height: 110)
                    .scrollContentBackground(.hidden)
                    .fieldWell()
                    .disabled(running)
                Text("The fill prose — the component restated as a whole, and the facts it must be "
                     + "written from. A kept fill replaces it with the instruction it was given, so "
                     + "a sentence about one turn narrows the contract for every later one. An empty "
                     + "box records none, and a contract empty in every field reads as implied again "
                     + "— whatever decision the record still carries.")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("Invariants")
                TextEditor(text: $invariants)
                    .font(.appBody.monospaced())
                    .frame(height: 60)
                    .scrollContentBackground(.hidden)
                    .fieldWell()
                    .disabled(running)
                Text("One per line: what must always hold, whatever the code becomes. The audit "
                     + "reads them; a fill has to keep them. An empty box clears them.")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(alignment: .leading, spacing: 4) {
                SectionHeading("Provides")
                TextField("sensing.particulate, sensing.temperature", text: $roles)
                    .textFieldStyle(.roundedBorder)
                    .disabled(running)
                Text("Capability paths from the shared vocabulary, comma-separated. A path the "
                     + "vocabulary does not know is refused rather than stored — a role nothing "
                     + "else can ask for is a claim, not a capability.")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            // A driver's device, and only a driver's: a library is code, and a bus field on it would
            // be a bus it does not have.
            if isDriver {
                VStack(alignment: .leading, spacing: 4) {
                    SectionHeading("Device")
                    // The segments are `busChoices`: the three named ones plus the record's own word
                    // when it names another (`sd_card` sits on `sdmmc`). A selection matching no tag
                    // draws no segment at all — the bus would be invisible here, and the first click
                    // would rewrite it.
                    Picker("", selection: $bus) {
                        ForEach(Self.busChoices(bus), id: \.self) { choice in
                            Text(Self.busLabel(choice)).tag(choice)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .disabled(running)
                    HStack(alignment: .top, spacing: 12) {
                        TextField(component, text: $part)
                            .textFieldStyle(.roundedBorder)
                            .disabled(running)
                        TextField("0x69", text: $address)
                            .textFieldStyle(.roundedBorder)
                            .disabled(running)
                    }
                    Text("The part number is the key the corpus is looked up by — often the same "
                         + "word as the component, and not always. Leaving it empty records no "
                         + "device, which is honest only if the component has none.")
                        .font(.appMicro)
                        .foregroundStyle(theme.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    // MARK: - Acting

    /// Open the fields on what the record says **now**, so a revision starts from the contract rather
    /// than from the last time this card was open.
    private func begin() {
        let spec = reading?.spec
        prose = spec?.description ?? ""
        invariants = (spec?.invariants ?? []).joined(separator: "\n")
        roles = (spec?.provides ?? []).joined(separator: ", ")
        part = spec?.device?.part ?? ""
        bus = spec?.device?.bus ?? "i2c"
        address = spec?.device?.address ?? ""
        failure = nil
        editing = true
    }

    /// One invariant per line, one role per comma: whitespace and empty entries are dropped here
    /// rather than sent on — an empty line is not an invariant, and the core would refuse an empty
    /// role path as a misspelling.
    private var invariantsArgument: [String] { Self.lines(invariants) }

    /// The capabilities a person typed, split on commas.
    private var rolesArgument: [String] { Self.terms(roles) }

    /// The buses the picker offers by name. The core takes **any** non-empty word for a bus — it
    /// lower-cases it and asks only that it say something (`component_spec.rs`) — so these three are
    /// a convenience, not the vocabulary.
    static let namedBuses = ["i2c", "spi", "uart"]

    /// The segments a device's bus gets: the three named ones, and the recorded word itself when the
    /// record names something else. Static so it can be checked without a view — a pane that hides
    /// the bus the record states is worse than one that shows a word the picker had to grow a
    /// segment for.
    static func busChoices(_ bus: String) -> [String] {
        namedBuses.contains(bus) || bus.isEmpty ? namedBuses : namedBuses + [bus]
    }

    /// What a segment is called: the three buses have the names people use for them, and any other
    /// word is shown as the record spells it rather than prettied into something the record does not
    /// say.
    static func busLabel(_ bus: String) -> String {
        switch bus {
        case "i2c": return "I²C"
        case "spi": return "SPI"
        case "uart": return "UART"
        default: return bus
        }
    }

    /// Text one entry per line, trimmed, with the empty lines dropped. Static so the structure can be
    /// checked without a view: what is sent is what the core validates, and a stray blank line reads
    /// to the core as an invariant nobody can follow.
    static func lines(_ text: String) -> [String] {
        text.split(separator: "\n")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    /// Comma-separated text, trimmed, with the empty terms dropped.
    static func terms(_ text: String) -> [String] {
        text.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    /// Save the contract. A refusal is the core's sentence — an unknown role, a device on a library,
    /// a kind that disagrees with the manifest — and it is shown as written, with the fields still
    /// open so the person can correct one word rather than retype the card.
    private func save() {
        running = true
        failure = nil
        let driver = isDriver
        let statedPart = part.trimmingCharacters(in: .whitespacesAndNewlines)
        let statedAddress = address.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            let (result, error) = await bridge.reviseComponentSpec(
                root: root,
                name: component,
                description: prose,
                invariants: invariantsArgument,
                roles: rolesArgument,
                // A driver's device is stated whole — an empty part is "no device". Anything else is
                // not asked for one, so none of the three keys is sent and the device is left alone.
                part: driver ? statedPart : nil,
                bus: driver ? bus : nil,
                address: driver ? statedAddress : nil
            )
            await MainActor.run {
                running = false
                if let error {
                    failure = error
                    return
                }
                editing = false
                let changed = (result?["changed"] as? Bool) ?? false
                let source = (result?["source"] as? String) ?? "unchanged"
                // "Recorded" rather than "revised": the card sends every field it shows, so the core
                // cannot tell a corrected word from a re-statement — and a re-statement is a real
                // action, because it is what turns a spec the tree merely implies into one stated
                // here. Claiming a difference the card cannot see would be the one thing this pane
                // must not do.
                answered(changed
                         ? "Recorded \(component)'s contract (\(source)). The next Write starts "
                           + "from these words."
                         : "The contract is unchanged (\(source)).")
            }
        }
    }
}