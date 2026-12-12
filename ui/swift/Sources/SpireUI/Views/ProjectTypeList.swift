import SwiftUI

/// The **New project** list.
///
/// One list, in three places that all mean the same thing: the welcome screen, the actions for a
/// folder that has no project in it yet, and the empty state of the project dashboard. Shared rather
/// than written three times, because a row that means the same thing in three places should not be
/// three rows that can drift apart.
///
/// A flat list, deliberately — and drawn flat too: the rows stand on their own, with no group
/// sub-heading over them. The structure of a project is one of a handful of things, and a tree of
/// questions to arrive at one of them is a tree of questions to get past.
struct ProjectTypePicker: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    /// Where the project goes.
    ///
    /// `nil` on the welcome screen, which asks. A directory everywhere else: the folder is already
    /// open, so it is already decided, and the sheet only needs a name.
    var fixedLocation: String? = nil

    @State private var creating: ProjectType?

    var body: some View {
        // No group sub-heading: the visible list is flat. "Embedded" named the only group there is,
        // over two rows that already say what they make — a label that costs a line and decides
        // nothing. The grouping stays in the model for ordering, not in the drawing.
        VStack(alignment: .leading, spacing: ProjectListMetrics.groupSpacing) {
            ForEach(ProjectTypeGroup.all) { group in
                ForEach(group.types) { type in
                    ProjectTypeRow(type: type) { choose(type) }
                }
            }
        }
        .sheet(item: $creating) { type in
            // Only a row carrying a structure key can open this — `choose` refuses the rest — so the
            // sheet taking a non-optional key is a fact about this call site, not a check inside it.
            if let structure = type.structure {
                CreateProjectSheet(type: type, structure: structure, fixedLocation: fixedLocation)
                    .environment(bridge)
                    .environment(theme)
            }
        }
    }

    /// A row whose structure key is not written yet does nothing. It is still shown, because what is
    /// coming is worth seeing, but it does not open a sheet that could not scaffold anything.
    private func choose(_ type: ProjectType) {
        guard type.structure != nil else { return }
        creating = type
    }
}

/// A sub-heading over a group of cards — "Recently Opened Projects", "Board".
///
/// A line of the sub-heading's own font rather than a fixed offset, so a heading and the cards under
/// it stay level when the app's text scale changes.
struct SectionHeading: View {
    @Environment(AppTheme.self) private var theme

    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(.appSubheading.weight(.semibold))
            .foregroundStyle(theme.textSecondary)
    }
}

/// The vertical rhythm these lists are laid out on.
///
/// Named once because the welcome screen's columns have to agree on it: the agreement *is* the
/// alignment, and two columns that each spell `16` and `8` are two columns that can drift.
enum ProjectListMetrics {
    /// Between a heading and the first card under it.
    static let columnSpacing: CGFloat = 16
    /// Between a section's sub-heading and its cards, and between the cards themselves.
    static let groupSpacing: CGFloat = 8
}

/// One project type. The whole card is the target, and its structure is the one both columns' first
/// cards are measured against — the Open button in particular, which matches these metrics so the
/// two columns' first cards are the same height.
struct ProjectTypeRow: View {
    @Environment(AppTheme.self) private var theme

    let type: ProjectType
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(type.title).font(.appBody.weight(.semibold))
                    Text(type.subtitle).font(.appSmall).foregroundStyle(theme.textSecondary)
                }
                Spacer(minLength: 8)
                Image(systemName: "chevron.right")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 11)
            .frame(maxWidth: .infinity, alignment: .leading)
            // The welcome screen's list is a list of rows, so its rows are the app's rows.
            .rowStyle(selected: false, theme: theme)
        }
        .buttonStyle(.plain)
        // A row with no structure key has nothing to scaffold yet. It says so on hover rather than
        // opening a sheet that would have to refuse.
        .help(type.structure == nil ? "\(type.title) is not available yet" : type.subtitle)
    }
}

#Preview {
    ProjectTypePicker()
        .environment(SpireBridge.shared)
        .environment(AppTheme())
        .padding(20)
        .frame(width: 500)
}
