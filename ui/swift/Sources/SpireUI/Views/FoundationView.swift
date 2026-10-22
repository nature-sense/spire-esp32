import SwiftUI

/// The **Foundation** workspace: the boards and the chips, the component library, the knowledge
/// corpus and the tools, as sections of one place rather than five floating windows.
///
/// It has its own labeled navigation because the questions differ in kind, and the section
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
        VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
            // No "Foundation" heading: the workspace bar above already says which world this is in
            // the loudest text on screen, and the section names below say what the pane holds. A
            // second label only repeated the mode.
            ForEach(FoundationSection.allCases) { item in
                sectionRow(item)
            }

            Spacer(minLength: 0)
        }
        .padding(.top, ControlMetrics.cardPadding)
        .padding(.horizontal, ControlMetrics.spacing)
        .frame(width: 215)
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
                    .font(.appSmall)
                    .frame(width: 18)
                    .foregroundStyle(active ? theme.accent : theme.textSecondary)
                Text(item.rawValue)
                    .font(.appBody)
                    .foregroundStyle(active ? theme.textPrimary : theme.textSecondary)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
            .padding(.vertical, ControlMetrics.rowVerticalPadding)
            .rowStyle(selected: active, theme: theme)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(item.summary)
    }

    // MARK: - Content

    @ViewBuilder
    private var content: some View {
        switch section {
        case .boards:
            ConfigurationViewerView(section: .boards)
        case .chips:
            ConfigurationViewerView(section: .chips)
        case .tools:
            ToolsOverviewView()
        case .library:
            LibraryViewer()
        case .knowledge:
            RagView()
        }
    }
}
