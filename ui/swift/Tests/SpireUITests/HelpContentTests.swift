import Testing
@testable import SpireUI

/// **The help documents are documents.**
///
/// The prose itself is not pinned here — wording should be free to change. What is pinned is the
/// structure the portal relies on: a name to title the window with, a body that opens with a heading
/// (so a window never opens on an untitled wall of text), and a title no other topic uses, because
/// the portal keys its open windows by title and a duplicate would make one card's "?" bring up
/// another card's document.
struct HelpContentTests {
    /// Every topic a screen header or a card can open.
    private var topics: [HelpTopic] {
        [
            HelpContent.boardsOverview, HelpContent.chipsOverview,
            HelpContent.identity, HelpContent.realizes, HelpContent.provides,
            HelpContent.pins, HelpContent.carries, HelpContent.capabilities,
            HelpContent.build, HelpContent.bsp, HelpContent.device,
            HelpContent.libraryHints,
        ]
    }

    @Test func everyTopicHasATitleAndADocument() {
        for topic in topics {
            #expect(!topic.title.isEmpty)
            #expect(!topic.markdown.isEmpty, "\(topic.title) has no document")
        }
    }

    @Test func everyDocumentOpensWithAHeading() {
        for topic in topics {
            #expect(topic.markdown.hasPrefix("# "),
                    "\(topic.title) does not open with a level-1 heading")
        }
    }

    @Test func everyWindowTitleIsUnique() {
        let titles = topics.map(\.title)
        #expect(Set(titles).count == titles.count, "duplicate help titles: \(titles)")
    }
}
