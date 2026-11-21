import AppKit
import SwiftUI

/// A **picture of the board**, when the catalogue has one.
///
/// The board YAML names it (`image:`), and the core resolves a bare filename against the YAML's own
/// directory before it reaches the client — so this view is handed either an absolute path or an
/// `http(s)` URL. A path that is not there draws nothing, so a missing asset degrades to no card
/// rather than to an empty box.
struct BoardPicture: View {
    let source: String

    /// Whether there is something to try — an existing file, or a remote URL. Lets the detail pane
    /// decide whether to draw the card at all instead of leaving an empty surface behind.
    static func isAvailable(_ source: String) -> Bool {
        if remoteURL(source) != nil { return true }
        return FileManager.default.fileExists(atPath: source)
    }

    private static func remoteURL(_ source: String) -> URL? {
        guard let url = URL(string: source),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https" else { return nil }
        return url
    }

    var body: some View {
        Group {
            if let image = NSImage(contentsOfFile: source) {
                Image(nsImage: image)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFit()
            } else if let url = Self.remoteURL(source) {
                AsyncImage(url: url) { phase in
                    if case .success(let image) = phase {
                        image.resizable().interpolation(.high).scaledToFit()
                    } else {
                        Color.clear.frame(height: 0)
                    }
                }
            }
        }
        // A board photo is reference, not hero: capped so a near-square shot does not push the
        // facts below it off the first screenful. The width is left to the card, so a narrow pane
        // simply scales the picture down.
        .frame(maxWidth: .infinity, maxHeight: 320)
        .accessibilityLabel("Picture of the board")
    }
}
