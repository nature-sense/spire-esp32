import Foundation

/// **A composition the core composed** — what `createProject/ComposeApplication` answers, held the way
/// the review and the scaffold need it.
///
/// The compose door is the second way into a reviewed design: a description and a board in, a validated
/// composition out. It answers the three things `createProject/ParseComposition` answers — the spec as
/// JSON (**what the scaffold is handed**, never the decoded type), the same document for reading, and
/// the door the core named (`model`) — plus the two things only a composed design has: the **text** the
/// design was rendered to, and the **file** it was written into when the caller named a tree.
///
/// It is a value, not a bridge call's return tuple, because three of its fields travel together into
/// `ApplicationAuthoring.Reviewed` and the fourth decides what the pane says about the file.
struct ComposedComposition {
    /// The design as it came back, for reading — the review, and the chip the build runs for.
    let design: ApplicationDesign
    /// The spec as it must go back, untouched: exactly the value `ParseComposition` hands to a review.
    let spec: [String: Any]
    /// The composition **text** the core rendered the design to — the file's own content, which is
    /// what `write_composition` writes and what a person reads in `composition.spire`.
    let composition: String
    /// The door the core named for this design: `model`, for a design the model composed.
    let source: String?
    /// The file the design landed in, when the caller named a `rootDir`. `nil` for a compose that was
    /// asked for a design and no tree.
    let file: CompositionFile?
    /// The board's own note about how the design was resolved against it, when it had anything to say
    /// — a resource the board does not wire is refused rather than noted, so what arrives here is the
    /// remark `board_compat` makes about what it *did* resolve.
    let note: String?
}

/// **A composition file a door wrote, or refused to** — the answer's `file: { path, written, note }`.
///
/// `written == false` is not a failure: the file holds a comment or a hand edit, so it is the
/// person's, and the note names the file to edit instead of replacing it. The pane shows that note,
/// because a design that is not in the tree is a thing its owner has to know before scaffolding.
struct CompositionFile {
    /// The path the composition belongs at, whether or not it was written.
    let path: String
    /// Whether the file now holds this design.
    let written: Bool
    /// Why it was not written — or, when it was, anything the write has to say.
    let note: String?
}
