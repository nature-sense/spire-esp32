import SwiftUI

/// The **authoring** sheet — **Add board**, **Add chip** or **Add component**: the conversation,
/// opened large and focused.
///
/// An authoring flow is a conversation, not a single prompt — the assistant asks which board (or
/// chip, or which component and what kind), the answer is a turn of its own, and the flow then
/// reports what it wrote and validated. The inline chat in the Actions pane is the wrong home for
/// that: its transcript is capped at a few lines and its composer is deliberately not focused (it
/// would steal the keyboard from the pane), so a flow started from there put the assistant's
/// question in a place too small to answer from.
///
/// This is the same `ChatPanelView` the floating panel shows, given the window instead of a corner of
/// it — and because it is non-compact, the composer takes focus on appear, which is the whole point:
/// the sheet opens with the question asked and the cursor in the field that answers it.
///
/// One view serves all the authoring flows; `title` says which, and the prompt that opened the sheet
/// chose it (`bridge.captureDialogTitle`).
struct CaptureDialog: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    /// The sheet's title — **Add board**, **Add chip** or **Add component** — from the bridge, so it
    /// matches the conversation's prompt rather than being decided again here.
    var title: String = "Add board"

    var body: some View {
        ChatPanelView(
            compact: false,
            title: title,
            showsAuthoringShortcuts: false,
            onClose: { bridge.showCaptureDialog = false }
        )
        .padding(ControlMetrics.cardSpacing)
        .frame(minWidth: 640, idealWidth: 700, minHeight: 600, idealHeight: 640)
        .background(theme.background)
    }
}
