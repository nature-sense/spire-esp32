import SwiftUI

/// The assistant chat: a transcript, the authoring shortcuts, and a composer.
///
/// One implementation, four homes: floated over the window when **Toggle Chat** (⌘⇧C) is chosen,
/// embedded (`compact: true`) in the project's Actions pane, filling an **Add board** / **Add chip** /
/// **Add component** / **New application** sheet, and inline in an application's **design card** —
/// where the board-first compose opens it with the board and description already stated. All four
/// read the same `bridge.messages` and send
/// through the same `sendChatMessage` — and that method is the one that reaches the
/// `IntentRouterActor`, so "Add board…" here is exactly what typing the prompt does.
struct ChatPanelView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    /// Embedded in a pane: no close button, no card chrome, and a bounded transcript. The floating
    /// panel lets the transcript take the panel's height.
    var compact: Bool = false
    /// The header's word for this conversation. An authoring sheet says "Add board", "Add chip" or
    /// "Add component", because that is the question it is open to answer; everywhere else it is
    /// the assistant's chat.
    var title: String = "Assistant"
    /// Whether the header offers the authoring shortcuts — **Add board…** and **Add component…**.
    /// An authoring sheet declines them: that sheet *is* the conversation, and a button that
    /// re-opened it would be a second door into the same room.
    var showsAuthoringShortcuts: Bool = true
    /// Whether the composer takes focus when the view appears.
    ///
    /// The floating panel does (it was opened to be typed in), the embedded pane does not (it would
    /// steal the keyboard from the navigator), and the design card's inline compose does — the turn it
    /// seeds usually ends in a question, and the answer has nowhere to go if the field is not focused.
    /// `nil` keeps the view's own default, `!compact`.
    var focusesComposer: Bool? = nil
    /// Dismiss the floating panel, or the capture sheet. Only used when not `compact`.
    var onClose: (() -> Void)? = nil

    @State private var chatInput = ""
    @FocusState private var inputFocused: Bool
    /// The capture's per-round progress line, read off the shared activity stream while the sheet
    /// (or any chat surface) is up. Shown under "Working…" so a long capture reads as steps rather
    /// than a stall.
    @State private var captureProgress = CaptureProgressModel()

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header

            if !bridge.messages.isEmpty {
                transcript
                    .padding(.horizontal, ControlMetrics.cardPadding)
                    .padding(.top, ControlMetrics.spacing)
            }

            composer

            if bridge.isProcessing || captureProgress.snapshot != nil {
                VStack(alignment: .leading, spacing: 4) {
                    if bridge.isProcessing {
                        HStack(spacing: 6) {
                            ProgressView().controlSize(.small)
                            Text("Working…")
                                .font(.appMicro)
                                .foregroundStyle(theme.textTertiary)
                        }
                    }
                    // The capture's flow, when the coordinator stamped one: the stages it ran, and —
                    // when it stopped — the stage that refused with the refusal under it. Kept up
                    // after the turn ends so the verdict stays readable, and cleared when the next
                    // turn begins (`reset` below).
                    if let snapshot = captureProgress.snapshot {
                        CaptureFlowView(snapshot: snapshot, compact: compact)
                    } else if let step = captureProgress.latest {
                        // A component or application create emits a line and no flow: the current
                        // step is the difference between a wait that reads as work and one that
                        // reads as a stall.
                        Text(step)
                            .font(.appMicro)
                            .foregroundStyle(theme.textTertiary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
                .padding(.horizontal, ControlMetrics.cardPadding)
                .padding(.bottom, ControlMetrics.spacing)
            }
        }
        .padding(.vertical, compact ? 0 : ControlMetrics.cardPadding)
        .background(compact ? Color.clear : theme.surface)
        .clipShape(RoundedRectangle(cornerRadius: compact ? 0 : 12))
        .overlay(
            RoundedRectangle(cornerRadius: compact ? 0 : 12)
                .stroke(theme.divider, lineWidth: compact ? 0 : 1)
        )
        .onAppear {
            if focusesComposer ?? !compact { inputFocused = true }
            captureProgress.start(using: bridge.sharedBuildService)
        }
        .onDisappear {
            captureProgress.stop()
        }
        // A fresh turn starts with a clean slate: the previous capture's final step must not sit
        // under "Working…" as though it were this one's first.
        .onChange(of: bridge.isProcessing) { _, processing in
            if processing { captureProgress.reset() }
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            Image(systemName: "bubble.left.and.bubble.right")
                .foregroundStyle(theme.accent)
            Text(title)
                .font(.appSmall.weight(.semibold))
                .foregroundStyle(theme.textSecondary)
            Spacer(minLength: 0)
            if showsAuthoringShortcuts {
                authoringButton(
                    "Add board…",
                    systemImage: "plus.rectangle.on.rectangle",
                    help: "Capture a new board into the catalogue, or reopen the running capture"
                ) {
                    Task { await bridge.startBoardCapture() }
                }
                authoringButton(
                    "Add component…",
                    systemImage: "shippingbox",
                    help: "Create a driver or a library component in the component library, with the assistant"
                ) {
                    Task { await bridge.startComponentCreate() }
                }
                // **An open application authors in its own card, not here.** With an application
                // open, the right pane's design card *is* the board-first flow: it has the picker and
                // the description, and it opens the conversation in the pane. A shortcut that opened
                // a second, sheet-sized copy of that conversation is the confusion the card exists to
                // end, so it is offered only where there is no application to author in place.
                if !bridge.openProjectIsApplication {
                    authoringButton(
                        "New application…",
                        systemImage: "wand.and.stars",
                        help: "Compose an application — its board, units and wiring — with the assistant"
                    ) {
                        Task { await bridge.startApplicationCreate() }
                    }
                }
            }

            if !compact, let onClose {
                Button { onClose() } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(theme.textTertiary)
                }
                .buttonStyle(QuietButtonStyle())
                .help("Close chat")
            }
        }
        .padding(.horizontal, ControlMetrics.cardPadding)
        .padding(.top, compact ? ControlMetrics.spacing : 0)
        .padding(.bottom, 6)
    }

    /// One authoring shortcut in the header: a word when there is room, a glyph in the compact
    /// pane. The embedded chat is a narrow column, and two labeled buttons there would crowd the
    /// composer's title out of it; the tooltip carries the word that the glyph drops.
    private func authoringButton(
        _ title: String,
        systemImage: String,
        help: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            if compact {
                Image(systemName: systemImage)
                    .font(.appSmall)
            } else {
                Label(title, systemImage: systemImage)
                    .font(.appSmall)
            }
        }
        .buttonStyle(QuietButtonStyle())
        .help(help)
    }

    /// The conversation so far, newest last. Bounded when embedded so a long capture does not push
    /// the pane's actions out of view; full-height when floated.
    private var transcript: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(bridge.messages) { message in
                    bubble(message)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxHeight: compact ? 180 : .infinity)
    }

    /// One message. The role tints the label, so a question and an answer read apart.
    private func bubble(_ message: ChatMessage) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(message.role.rawValue.uppercased())
                .font(.appMicro.weight(.semibold))
                .foregroundStyle(roleColor(message.role))
            content(for: message)
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.background)
        .clipShape(RoundedRectangle(cornerRadius: 6))
    }

    /// The message body. The user's own words stay literal — what they typed is what they see —
    /// while the assistant's replies are rendered as Markdown: a capture report is headings,
    /// bullets and file paths, and the raw asterisks were noise.
    @ViewBuilder
    private func content(for message: ChatMessage) -> some View {
        if message.role == .user {
            Text(message.content)
                .font(.appSmall)
                .foregroundStyle(theme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            MarkdownText(message.content)
                .textSelection(.enabled)
        }
    }

    private func roleColor(_ role: MessageRole) -> Color {
        switch role {
        case .user: return theme.accent
        case .assistant: return theme.textSecondary
        case .system: return theme.textTertiary
        }
    }

    /// Prompt input row. The same well the panes' search fields sit in, so "type here" looks the
    /// same whether the text filters a list or asks a question — the composer is not a second kind
    /// of input.
    private var composer: some View {
        HStack(spacing: ControlMetrics.spacing) {
            TextField("Send a prompt to the assistant…", text: $chatInput)
                .textFieldStyle(.plain)
                .focused($inputFocused)
                .onSubmit { send() }
            Button {
                send()
            } label: {
                Image(systemName: "arrow.up.circle.fill")
                    .font(.appTitle2)
                    .foregroundStyle(canSend ? theme.accent : theme.textTertiary)
            }
            .buttonStyle(QuietButtonStyle())
            .disabled(!canSend)
            .help("Send")
        }
        .fieldWell()
        .padding(.horizontal, ControlMetrics.cardPadding)
        .padding(.vertical, ControlMetrics.spacing)
    }

    /// Whether the send arrow should be the accent: only when pressing it can actually send —
    /// something typed, and nothing already in flight.
    private var canSend: Bool {
        !chatInput.trimmingCharacters(in: .whitespaces).isEmpty && !bridge.isProcessing
    }

    private func send() {
        let text = chatInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        chatInput = ""
        Task { await bridge.sendChatMessage(text) }
    }
}
