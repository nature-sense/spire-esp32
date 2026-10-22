import SwiftUI

// MARK: - Shared card and row styling

/// The app's **one card**: rounded `theme.surface` fill, hairline border, shared padding.
///
/// It lives beside `Controls.swift` because a card and a selectable row are the two surfaces every
/// pane is built from — one definition each is what keeps them from drifting apart as the panes
/// change. The numbers come from `ControlMetrics`, so a card and the search field above it agree.
extension View {
    func cardStyle(theme: AppTheme) -> some View {
        cardStyle(theme: theme, border: theme.border, borderWidth: 0.5)
    }

    /// The same card with its hairline replaced.
    ///
    /// One panel states something with its border — the build log wears an accent ring while a run is
    /// live — and it should still be the shared card underneath, not a fourth copy of the geometry.
    func cardStyle(theme: AppTheme, border: Color, borderWidth: CGFloat) -> some View {
        self
            .padding(ControlMetrics.cardPadding)
            .background(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .fill(theme.surface)
            )
            .overlay(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .stroke(border, lineWidth: borderWidth)
            )
    }

    /// The app's **one selectable row**: a card that takes the accent when it is the selection.
    ///
    /// Unselected is the same `surface` + hairline as `cardStyle`, so a list of rows reads as a list
    /// of cards; selected adds the accent fill and an accent stroke of its own weight.
    func rowStyle(selected: Bool, theme: AppTheme) -> some View {
        self
            .background(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .fill(selected ? theme.accentBackground : theme.surface)
            )
            .overlay(
                RoundedRectangle(cornerRadius: ControlMetrics.cornerRadius)
                    .stroke(selected ? theme.accent : theme.border,
                            lineWidth: selected ? 1 : 0.5)
            )
    }
}
