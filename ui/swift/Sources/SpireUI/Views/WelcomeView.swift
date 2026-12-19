import SwiftUI
import AppKit

/// The welcome screen — **one pane**, beside the icon bar.
///
/// One list: **Open project** and its children, then **New project** and its children, read top to
/// bottom. The project types are a flat list rather than a wizard: the structure of a project is one of a
/// handful of things, and a tree of questions to arrive at one of them is a tree of questions to get
/// past.
///
/// The icon bar stays. It is the application's own navigation, and nothing here is about a project —
/// there is not one open yet.
/// A delete waiting for confirmation: which recent project, and whether its folder goes too.
private struct PendingDelete: Identifiable {
    let id = UUID()
    let project: RecentProject
    let files: Bool
}

struct WelcomeView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme
    @State private var isOpening = false
    @State private var pendingDelete: PendingDelete?

    var body: some View {
        // No masthead: the app's name and hammer now live at the right end of the workspace bar,
        // which is above every screen. One list, not two columns: "Open project" and its children,
        // then "New project" and its children — two ways to begin, read top to bottom.
        VStack(alignment: .leading, spacing: ProjectListMetrics.columnSpacing) {
            columnHeading("Open project")
            openButton

            VStack(alignment: .leading, spacing: ProjectListMetrics.groupSpacing) {
                SectionHeading("Recently Opened Projects")
                recentList
            }

            // More air above this section than between a heading and its cards: "New project" is
            // the second of two ways to begin, not another child of the first.
            columnHeading("New project")
                .padding(.top, 24)
            ProjectTypePicker()

            Spacer(minLength: 0)
        }
        .padding(.top, 64)
        .padding(.horizontal, 28)
        // One column, not two: the width that used to be split across the columns now holds the
        // whole list, so the rows keep the density a column had instead of stretching across the
        // window.
        .frame(maxWidth: 560)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        // A faint accent glow at the top, fading into the window background by mid-height: a flat
        // grey field was what made dark mode read as "dark on dark". It is derived from the accent
        // rather than a hard-coded grey ramp, so it warms up in both light and dark.
        .background(
            LinearGradient(
                colors: [theme.accent.opacity(0.12), theme.accent.opacity(0)],
                startPoint: .top,
                endPoint: UnitPoint(x: 0.5, y: 0.45)
            )
            .background(theme.background)
        )
        .onAppear { bridge.loadRecentProjects() }
        .alert(item: $pendingDelete) { pending in
            Alert(
                title: Text(
                    pending.files
                        ? "Delete “\(pending.project.name)” and its folder?"
                        : "Delete “\(pending.project.name)”’s Spire data?"
                ),
                message: Text(
                    pending.files
                        ? "This removes the project folder and all of its Spire records. This cannot be undone."
                        : "This removes the project’s Spire records (.spire: graph store, logs and snapshots). The project folder is left untouched."
                ),
                primaryButton: .destructive(Text(pending.files ? "Delete Folder" : "Delete Data")) {
                    Task {
                        await bridge.deleteProject(
                            root: pending.project.path,
                            deleteFiles: pending.files
                        )
                    }
                },
                secondaryButton: .cancel()
            )
        }
    }

    // MARK: - Open

    /// Metrics match `ProjectTypeRow` exactly — same fonts, same padding, same corner radius from
    /// `ControlMetrics` — so the Open card and the project-type rows read as siblings in one list. The
    /// solid accent fill is what marks this as the primary action: a tint of it was not enough of a
    /// focal point on a dark field, so this card is the one place the accent runs at full strength.
    private var openButton: some View {
        Button { chooseProjectFolder() } label: {
            HStack(spacing: 10) {
                if isOpening {
                    ProgressView().controlSize(.small).tint(.white)
                } else {
                    Image(systemName: "folder")
                        .font(.appTitle3)
                        .foregroundStyle(.white)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text("Open project…")
                        .font(.appBody.weight(.semibold))
                        .foregroundStyle(.white)
                    Text("Choose an existing project folder")
                        .font(.appSmall)
                        .foregroundStyle(.white.opacity(0.85))
                }
                Spacer(minLength: 8)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 11)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius).fill(theme.accent))
        }
        .buttonStyle(.plain)
        .disabled(isOpening)
    }

    @ViewBuilder
    private var recentList: some View {
        if bridge.recentProjects.isEmpty {
            Text("No projects opened yet")
                .font(.appBody)
                .foregroundStyle(theme.textTertiary)
                .padding(.vertical, 6)
        } else {
            VStack(spacing: ProjectListMetrics.groupSpacing) {
                ForEach(bridge.recentProjects) { project in
                    recentRow(project)
                }
            }
        }
    }

    private func recentRow(_ project: RecentProject) -> some View {
        HStack(spacing: 0) {
            Button { open(path: project.path) } label: {
                HStack(spacing: 10) {
                    Image(systemName: "folder").foregroundStyle(theme.accent)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(project.name).font(.appBody.weight(.medium))
                        Text(project.path)
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer(minLength: 8)
                }
            }
            .buttonStyle(.plain)

            // A sibling of the open button, so the X never opens the project by accident.
            Button { bridge.removeRecentProject(path: project.path) } label: {
                Image(systemName: "xmark.circle.fill")
                    .font(.appSize(13))
                    .foregroundStyle(theme.textTertiary)
            }
            .buttonStyle(.plain)
            .help("Remove from recent projects")

            // Deleting is a different act from forgetting the list entry: metadata only by default,
            // the folder as an explicit second choice, each behind a confirmation.
            Menu {
                Button("Delete Spire Data…", role: .destructive) {
                    pendingDelete = PendingDelete(project: project, files: false)
                }
                Button("Delete Project Folder…", role: .destructive) {
                    pendingDelete = PendingDelete(project: project, files: true)
                }
            } label: {
                Image(systemName: "ellipsis.circle")
                    .font(.appSize(13))
                    .foregroundStyle(theme.textTertiary)
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            .help("Delete project…")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        // A recent project is a row in a list of rows, so it wears the shared row surface — the same
        // `surface` + hairline `ProjectTypeRow` carries. Without it the two card styles in this one
        // list disagree about whether they are cards at all.
        .rowStyle(selected: false, theme: theme)
    }

    // MARK: - Shared

    private func columnHeading(_ title: String) -> some View {
        Text(title)
            .font(.appTitle3.weight(.semibold))
    }

    // MARK: - Actions

    /// The folder picker, unchanged: it works, and what it does — choose a directory — is exactly
    /// what this column is for.
    private func chooseProjectFolder() {
        NSApp.activate(ignoringOtherApps: true)

        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        panel.prompt = "Open"
        panel.message = "Choose a project directory"
        panel.directoryURL = FileManager.default.homeDirectoryForCurrentUser

        if panel.runModal() == .OK, let url = panel.url {
            open(path: url.path)
        }
    }

    private func open(path: String) {
        guard !isOpening else { return }
        isOpening = true
        defer { isOpening = false }
        Task { await bridge.openProject(root: path) }
    }
}

#Preview {
    WelcomeView()
        .environment(SpireBridge.shared)
        .environment(AppTheme())
        .frame(width: 1100, height: 700)
}
