import SwiftUI

/// The point sizes behind the app's type scale.
///
/// They live apart from `Font` so they can be read — a `Font` does not say how big it is, and this is
/// the one thing about the scale worth asserting: nothing is drawn smaller than the floor, and the
/// roles keep their order from `micro` up to `title`.
enum AppTextScale {
    static let micro: CGFloat = 13
    static let small: CGFloat = 14
    static let body: CGFloat = 16
    static let subheading: CGFloat = 16
    static let heading: CGFloat = 18
    static let title3: CGFloat = 21
    static let title2: CGFloat = 24
    static let title: CGFloat = 28

    /// A legacy size brought onto the scale: one step up, and never below the floor.
    static func size(_ points: CGFloat) -> CGFloat {
        max(points + 3, micro)
    }
}

/// **The app's one text scale.**
///
/// Every font in the UI is one of these, so "make the text bigger" is a change to this file rather
/// than five hundred scattered point sizes. The sizes are deliberately larger than macOS's own text
/// styles, which start at 10–11pt for caption text and are damped when Dynamic Type is raised — that
/// is why the small labels were hard to read on a large display.
///
/// A role fixes the **size**; the view still says how loud the text is, by chaining the weight at the
/// call site (`.appSmall.weight(.semibold)`). That keeps one place responsible for "how big" and the
/// call site responsible for "how much this matters" — the split `.caption`/`.caption.weight(…)`
/// already had, with the sizes raised.
///
/// These are **fixed** sizes and do not grow with Dynamic Type. That is on purpose: explicit point
/// sizes never did, and the platform's damped scaling was the reason half the app stayed small. The
/// system-drawn parts (menu bar, native controls, alerts) still follow `AppTheme.textScale`, so they
/// grow with the rest of the interface instead of shrinking relative to it.
///
/// Nothing is drawn smaller than `appMicro`: `appSize` clamps to it, so a legacy 8pt badge cannot
/// creep back in.
extension Font {
    /// The smallest text in the app — badges, counts, timestamps and dense status labels. The floor:
    /// nothing is drawn smaller than this.
    static let appMicro = Font.system(size: AppTextScale.micro)

    /// Row subtitles, captions and secondary detail: text that explains something rather than being
    /// the thing itself.
    static let appSmall = Font.system(size: AppTextScale.small)

    /// Reading text — prose, descriptions, log lines, input values.
    static let appBody = Font.system(size: AppTextScale.body)

    /// A section's supporting line, at body size. Its weight is the call site's to set.
    static let appSubheading = Font.system(size: AppTextScale.subheading)

    /// A section heading: larger, and semibold the way `.headline` was, so heading text keeps its
    /// intrinsic weight without every call site restating it.
    static let appHeading = Font.system(size: AppTextScale.heading, weight: .semibold)

    /// A pane title.
    static let appTitle3 = Font.system(size: AppTextScale.title3)

    /// A window or sheet title.
    static let appTitle2 = Font.system(size: AppTextScale.title2)

    /// The largest text in the app: the welcome screen and empty states.
    static let appTitle = Font.system(size: AppTextScale.title)

    /// A size on the same scale, for the places that need a specific one — mostly symbol sizes on
    /// icons and the `.system(size:)` labels left over from before the scale existed.
    ///
    /// Grows every size by a step and clamps to the floor, so a 9pt label reads like text rather than
    /// like a texture, while a 28pt display size stays proportional.
    static func appSize(_ points: CGFloat) -> Font {
        Font.system(size: AppTextScale.size(points))
    }
}
