import SwiftUI

/// The **Foundation** workspace: the boards, the tools, the component library and the knowledge
/// corpus, as sections of one place rather than four floating windows.
///
/// It has its own labeled navigation because the four questions differ in kind, and the section
/// names are the point. The sections are the same views the portals used to host — what changed is
/// that they render in the content area, where the workspace bar and status bar frame them, and
/// that they are browsable with no project open.
struct FoundationView: View {
    @Binding var section: FoundationSection
    @Environment(AppTheme.self) private var theme

    var body: some View {
        HStack(spacing: 0) {
            sectionList
            Divider().overlay(theme.divider)
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.background)
    }

    // MARK: - Section list

    private var sectionList: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Foundation")
                .font(.caption.weight(.semibold))
                .textCase(.uppercase)
                .foregroundStyle(theme.textTertiary)
                .padding(.horizontal, 12)
                .padding(.top, 14)
                .padding(.bottom, 6)

            ForEach(FoundationSection.allCases) { item in
                sectionRow(item)
            }

            Spacer(minLength: 0)
        }
        .frame(width: 190)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(theme.surface)
    }

    private func sectionRow(_ item: FoundationSection) -> some View {
        let active = item == section
        return Button {
            section = item
        } label: {
            HStack(spacing: 8) {
                Image(systemName: item.icon)
                    .font(.caption)
                    .frame(width: 16)
                    .foregroundStyle(active ? theme.accent : theme.textSecondary)
                Text(item.rawValue)
                    .font(.callout)
                    .foregroundStyle(active ? theme.textPrimary : theme.textSecondary)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(
                RoundedRectangle(cornerRadius: 7)
                    .fill(active ? theme.accentBackground : .clear)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 7)
                    .stroke(active ? theme.accent : .clear, lineWidth: 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(item.summary)
        .padding(.horizontal, 6)
    }

    // MARK: - Content

    @ViewBuilder
    private var content: some View {
        switch section {
        case .boards:
            ConfigurationViewerView()
        case .tools:
            ToolsOverviewView()
        case .library:
            LibraryViewer()
        case .knowledge:
            RagView()
        }
    }
}
