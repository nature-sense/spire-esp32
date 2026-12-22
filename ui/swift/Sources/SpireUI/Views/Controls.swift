import SwiftUI

/// **The app's one control layer.**
///
/// Every Foundation pane used to draw its own buttons, rows, badges and search boxes, and they had
/// drifted: three corner radii for the same "selected row", four capsule fills for the same "badge",
/// a `.plain` search box in one pane and a `.roundedBorder` one in the next — and primary actions
/// rendered in macOS's system blue while the accent is leaf green.
///
/// These are the primitives the panes share instead. Each is backed by `AppTheme` (colour) and
/// `AppTypography` (text), and each uses `ControlMetrics` so the rhythm is one number rather than a
/// number per call site.
enum ControlMetrics {
    /// The corner every card, row, field and button shares.
    static let cornerRadius: CGFloat = 8

    /// Padding inside a card.
    static let cardPadding: CGFloat = 12

    /// Between cards, and between the blocks of a detail pane: one gutter, so a grid of cards and a
    /// column of them are spaced by the same number.
    static let cardSpacing: CGFloat = 12

    /// Padding inside a selectable row (the sidebar lists).
    static let rowHorizontalPadding: CGFloat = 10
    static let rowVerticalPadding: CGFloat = 6

    /// Between stacked controls, and between rows: the same 8 the welcome screen's lists are laid
    /// out on. Taken from `ProjectListMetrics` rather than restated, so the Foundation panes and the
    /// welcome screen cannot drift into two rhythms.
    static let spacing = ProjectListMetrics.groupSpacing
}

// MARK: - Pill

/// A short fact that belongs to the row it sits on — a kind, a count, a build system.
///
/// One capsule for all of them: the accent tone for a fact that describes the thing itself, the
/// neutral tone for a count or a secondary label, and `.state` for the rare fact whose colour *is*
/// the fact — a change that was kept, one that was reverted, a tree that is dirty.
///
/// `systemImage` is for the fact that carries a glyph — the git chip's warning or checkmark. The
/// capsule, its padding and its type size stay this view's business either way.
struct Pill: View {
    enum Tone {
        case accent
        case neutral
        /// A fact whose colour *is* the fact — kept, reverted. The capsule stays the shared one; only
        /// the colour is the caller's, because a state the app reports is not a tone of the theme.
        case state(Color)
    }

    @Environment(AppTheme.self) private var theme

    private let text: String
    private let systemImage: String?
    private let tone: Tone

    init(_ text: String, systemImage: String? = nil, tone: Tone = .neutral) {
        self.text = text
        self.systemImage = systemImage
        self.tone = tone
    }

    var body: some View {
        HStack(spacing: 4) {
            if let systemImage {
                Image(systemName: systemImage)
            }
            Text(text)
        }
        .font(.appMicro.weight(.semibold))
        .foregroundStyle(labelColor)
        .padding(.horizontal, 7)
        .padding(.vertical, 2)
        .background(fill, in: Capsule())
    }

    private var labelColor: Color {
        switch tone {
        case .accent: return theme.accent
        case .neutral: return theme.textSecondary
        case .state(let color): return color
        }
    }

    private var fill: Color {
        switch tone {
        case .accent: return theme.accentBackground
        case .neutral: return theme.buttonBackground
        case .state(let color): return color.opacity(0.15)
        }
    }
}

// MARK: - Screen header

/// The one header every Foundation screen wears: the screen's name, an optional line beneath it, and
/// whatever the screen does from there — a spinner while it reads, the actions it offers.
///
/// The name is set in the same 24pt the workspace bar gives "Foundation" and "Project", so a pane
/// announces what it is in the voice the bar above already uses, and it is white on the `surface`
/// bar rather than the theme's text colour: the header is chrome that belongs to the window, not a
/// card inside the pane. Library's path and the Boards/Tools/Knowledge one-liners are the subtitle,
/// so every screen opens with the same structure — a name, a fact under it, and its actions at the right.
struct FoundationHeader<Trailing: View>: View {
    @Environment(AppTheme.self) private var theme

    private let title: String
    private let subtitle: String?
    private let subtitleIsSelectable: Bool
    private let trailing: Trailing

    init(_ title: String,
         subtitle: String? = nil,
         subtitleIsSelectable: Bool = false,
         @ViewBuilder trailing: () -> Trailing) {
        self.title = title
        self.subtitle = subtitle
        self.subtitleIsSelectable = subtitleIsSelectable
        self.trailing = trailing()
    }

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.appTitle2)
                    .foregroundStyle(.white)
                if let subtitle {
                    subtitleLine(subtitle)
                }
            }

            Spacer(minLength: 0)

            trailing
        }
        .padding(.horizontal, ControlMetrics.cardPadding)
        .padding(.vertical, 10)
        .background(theme.surface)
    }

    /// The line under the name. Only a fact worth copying — the library's path — is selectable; a
    /// one-line description of the pane is not.
    @ViewBuilder
    private func subtitleLine(_ subtitle: String) -> some View {
        let line = Text(subtitle)
            .font(.appMicro)
            .foregroundStyle(theme.textTertiary)
            .lineLimit(1)
            .truncationMode(.middle)
        if subtitleIsSelectable {
            line.textSelection(.enabled)
        } else {
            line
        }
    }
}

extension FoundationHeader where Trailing == EmptyView {
    /// A screen that offers nothing from its title row — no spinner, no button.
    init(_ title: String, subtitle: String? = nil) {
        self.init(title, subtitle: subtitle) { EmptyView() }
    }
}

// MARK: - Search field

/// The pane's filter box: magnifier, bare text field, and a clear button once there is something to
/// clear.
///
/// It sits *below* the card it is on — `textBackground` is the well the text lives in — so the field
/// reads as an input next to the `surface` rows rather than as another card.
struct SearchField: View {
    @Environment(AppTheme.self) private var theme

    private let prompt: String
    @Binding private var text: String
    /// Run on Return, for a field whose search is an **ask** rather than a filter — the knowledge
    /// pane queries a corpus, where the other panes filter a list they already hold. A filter leaves
    /// this nil and simply reads the binding.
    private let onSubmit: (() -> Void)?

    init(_ prompt: String, text: Binding<String>, onSubmit: (() -> Void)? = nil) {
        self.prompt = prompt
        self._text = text
        self.onSubmit = onSubmit
    }

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass")
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
            TextField(prompt, text: $text)
                .textFieldStyle(.plain)
                .font(.appBody)
                .foregroundStyle(theme.textPrimary)
                .onSubmit { onSubmit?() }
            if !text.isEmpty {
                Button { text = "" } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(theme.textTertiary)
                }
                .buttonStyle(QuietButtonStyle())
                .help("Clear")
            }
        }
        .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
        .padding(.vertical, ControlMetrics.rowVerticalPadding)
        .fieldWell()
    }
}

// MARK: - Field well

/// The well a bare text field sits in: `textBackground` inside the shared corner and hairline.
///
/// `SearchField` draws it, and so does the chat composer. Both are text beside `surface` rows rather
/// than another card, so the structure is one modifier instead of two copies that could drift.
struct FieldWell: ViewModifier {
    @Environment(AppTheme.self) private var theme

    func body(content: Content) -> some View {
        content
            .background(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .fill(theme.textBackground)
            )
            .overlay(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .stroke(theme.border, lineWidth: 0.5)
            )
    }
}

extension View {
    func fieldWell() -> some View {
        modifier(FieldWell())
    }
}

// MARK: - Row glyph legend

/// **The key to the dots at the end of a component row, in the order the work happens.**
///
/// A component is **added**, then **filled**, the fill is checked by its own gate, and the record it
/// leaves is audited against its sources — and a row's glyphs are that sequence made into three slots:
/// the **spec** dot (`spec` in the label, the add → fill progress), the last **edit**'s verdict, and a
/// warning when the spec's **sources** cite the wrong document. Each one's meaning lived only in its
/// tooltip, which is a thing you have to know to hover for; this spells the slots out once above the
/// list, in their left-to-right order, so the shorthand is readable before the first hover.
///
/// The `spec` dot is a **progress**, which is what makes "I ran a fill and it is still a stub" a thing
/// the row can say rather than a puzzle: hollow, nothing has been written; lower half, a spec was added
/// and no fill has been kept; filled, a fill was kept — and a fill only fills it when it passes the
/// component's own test, which the help text states. It names the *slots*, not a state: the real glyphs
/// are coloured per row, so the legend draws the plain symbol in tertiary text and leaves the colour to
/// the row it describes. The `sources` glyph appears on a row only when something is wrong, but it is
/// listed here always — the one time it shows up is exactly when the meaning needs to already be known.
struct ComponentStatusLegend: View {
    @Environment(AppTheme.self) private var theme

    var body: some View {
        HStack(spacing: 12) {
            item("circle", "spec",
                 "① add → ② fill — the component's spec, which the graph holds and SPIRE.component.yaml "
                 + "renders. Hollow: nothing written yet. Lower half: a spec was added and no fill has "
                 + "been kept (the fill has not run, or its gate refused it). Filled: a fill was kept. "
                 + "A fill only fills it when it passes the component's own test.")
            item("checkmark.circle", "last edit",
                 "③ verify — the newest change to the component's code (src/, include/): kept, already "
                 + "true, or refused and reverted. Orange means the code was kept but the record of it "
                 + "was not written.")
            item("exclamationmark.triangle.fill", "sources",
                 "④ audit — why the record cannot be trusted: the `device-facts` page the spec's "
                 + "facts cite (every fact must point at this part's own document), the kind the "
                 + "manifest states, the device a driver names, and the build requirements the "
                 + "catalogue states (sdkconfig lines, the host seam, the host test's include roots). "
                 + "Repair record clears it; Write does not.")
        }
        .font(.appMicro)
        .foregroundStyle(theme.textTertiary)
        .fixedSize(horizontal: false, vertical: true)
    }

    private func item(_ systemImage: String, _ name: String, _ help: String) -> some View {
        HStack(spacing: 3) {
            Image(systemName: systemImage)
            Text(name)
        }
        .help(help)
    }
}

// MARK: - Button styles

/// The primary action: the accent at full strength, white label.
///
/// This is the welcome screen's Open card, generalised. Without it a "prominent" button is macOS's
/// system blue, so the loudest control on every pane was the one colour the app does not use.
struct PrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    private let theme: AppTheme

    init(theme: AppTheme) {
        self.theme = theme
    }

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.appBody.weight(.semibold))
            .foregroundStyle(.white)
            .padding(.horizontal, 12)
            .padding(.vertical, ControlMetrics.rowVerticalPadding)
            .background(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .fill(theme.accent.opacity(configuration.isPressed ? 0.8 : 1))
            )
            .contentShape(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius))
            .opacity(isEnabled ? 1 : 0.45)
    }
}

/// An ordinary action: a quiet fill and the same hairline as a card, so it sits beside a row without
/// competing with the accent.
///
/// `tone: .destructive` is the one exception to "the accent is the only loud colour": a control that
/// removes something is red wherever it appears, and `role: .destructive` alone cannot say so — a
/// custom style decides its own colours, so the role would be dropped silently.
struct SecondaryButtonStyle: ButtonStyle {
    enum Tone {
        case normal
        case destructive
    }

    @Environment(\.isEnabled) private var isEnabled

    private let theme: AppTheme
    private let tone: Tone

    init(theme: AppTheme, tone: Tone = .normal) {
        self.theme = theme
        self.tone = tone
    }

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.appBody)
            .foregroundStyle(tone == .destructive ? Color.red : theme.textPrimary)
            .padding(.horizontal, 12)
            .padding(.vertical, ControlMetrics.rowVerticalPadding)
            .background(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .fill(theme.buttonBackground.opacity(configuration.isPressed ? 0.6 : 1))
            )
            .overlay(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .stroke(theme.border, lineWidth: 0.5)
            )
            .contentShape(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius))
            .opacity(isEnabled ? 1 : 0.45)
    }
}

/// No chrome at all: the affordance inside a row or a header (reload, clear, close).
///
/// It changes nothing but the hit area and a press dim, so the call site keeps deciding the colour —
/// a reload arrow is the accent, an X is tertiary text.
struct QuietButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, 4)
            .padding(.vertical, 2)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.6 : 1)
    }
}
