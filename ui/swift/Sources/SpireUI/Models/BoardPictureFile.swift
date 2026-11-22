import AppKit
import Foundation

/// **A picture being given to a board**: the picked file, re-encoded as PNG and named for the board.
///
/// The catalogue's rule is that a board's picture is *the board's* — one per board, named for it,
/// sitting beside its YAML. So a picked file is not attached under its own name: it becomes
/// `<board-id>.png`. Two things fall out of that. A board can never end up sharing a picture with
/// another board whose file happened to have the same name (`photo.png` twice), and the stored
/// file's extension always describes its bytes — a JPEG or a HEIC does not get filed as `.png`.
///
/// The decoding is AppKit's, the same decoder the app draws with, so anything `BoardPicture` can
/// display is something this can accept.
enum BoardPictureFile {
    /// The catalogue file name for `board`'s picture.
    static func name(for board: String) -> String {
        "\(board).png"
    }

    /// `source` written as `<board>.png` in a fresh temporary directory, or nil when it is not an
    /// image AppKit can decode.
    ///
    /// A directory per call keeps the picture's own name out of the way — the phone's `IMG_4821`
    /// is not left behind under a name nobody asked for — and nothing is written into the person's
    /// own folder. The caller removes the directory once the core has copied the file; the original
    /// is never moved or altered.
    static func prepare(_ source: URL, for board: String) -> URL? {
        guard let data = pngData(from: source) else { return nil }
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("spire-board-picture-\(UUID().uuidString)", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let dest = dir.appendingPathComponent(name(for: board))
            try data.write(to: dest)
            return dest
        } catch {
            try? FileManager.default.removeItem(at: dir)
            return nil
        }
    }

    /// `source` decoded and re-encoded as PNG, or nil when it is not an image.
    ///
    /// Two routes on purpose: `NSBitmapImageRep` decodes the raster formats directly and keeps their
    /// pixel dimensions, while `NSImage` is the one that knows HEIC. Trying the cheap route first
    /// keeps a picked PNG or JPEG from being pushed through the drawing machinery.
    static func pngData(from source: URL) -> Data? {
        if let data = try? Data(contentsOf: source),
           let rep = NSBitmapImageRep(data: data),
           let png = rep.representation(using: .png, properties: [:]) {
            return png
        }
        guard let image = NSImage(contentsOf: source),
              let tiff = image.tiffRepresentation,
              let rep = NSBitmapImageRep(data: tiff) else { return nil }
        return rep.representation(using: .png, properties: [:])
    }
}
