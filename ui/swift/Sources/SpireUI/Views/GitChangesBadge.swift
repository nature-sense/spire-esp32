import SwiftUI

/// Uncommitted-changes indicator for the project working tree.
///
/// Renders a compact chip ("● 54 uncommitted" / "✓ clean") in the main header
/// and opens a sheet with the full `git diff` plus a commit box. This is the
/// safety net for mutating actions — a mislabelled "Fix Warnings" once
/// reformatted 54 files with nothing in the UI drawing attention to it.
///
/// Refreshes when the project changes and whenever `bridge.buildCompletionTick`
/// advances (i.e. after any completed build / lint / test / clean / fix).
struct GitChangesBadge: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme
    let project: ProjectInfo

    @State private var summary: SpireBridge.GitSummary?
    @State private var loading = false
    @State private var showSheet = false

    private var refreshKey: String { "\(project.root)|\(bridge.buildCompletionTick)" }

    var body: some View {
        Button {
            showSheet = true
        } label: {
            if loading && summary == nil {
                // Facts aren't in yet: show the spinner alone rather than a chip
                // that would have to invent a state ("no git") before git answered.
                ProgressView().controlSize(.mini)
            } else {
                // The glyph + "54 uncommitted" chip is the `.state` pill: the tone
                // *is* the fact here (dirty / clean / git unavailable), while the
                // capsule, padding and type size stay `Pill`'s business.
                Pill(label, systemImage: icon, tone: .state(color))
            }
        }
        .buttonStyle(.plain)
        .help(help)
        .task(id: refreshKey) { await load() }
        .sheet(isPresented: $showSheet) {
            GitChangesSheet(project: project) { await load() }
        }
    }

    private var icon: String {
        guard let summary else { return "questionmark.circle" }   // git unavailable
        return summary.isDirty ? "exclamationmark.triangle.fill" : "checkmark.circle"
    }

    private var color: Color {
        guard let summary else { return theme.textSecondary }
        return summary.isDirty ? .orange : .green
    }

    private var label: String {
        guard let summary else { return "no git" }
        guard summary.isDirty else { return "clean" }
        return "\(summary.changedCount) uncommitted"
    }

    private var help: String {
        guard let summary else { return "Git status unavailable for this project" }
        guard summary.isDirty else { return "Working tree clean — nothing to commit" }
        var text = "\(summary.changedCount) uncommitted change\(summary.changedCount == 1 ? "" : "s")"
        if summary.untrackedCount > 0 { text += " (\(summary.untrackedCount) untracked)" }
        return text + " — click to review the diff"
    }

    private func load() async {
        loading = true
        summary = await bridge.gitStatus(path: project.root)
        loading = false
    }
}
