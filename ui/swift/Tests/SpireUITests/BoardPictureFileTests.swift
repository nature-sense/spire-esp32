import Testing
import AppKit
import Foundation
@testable import SpireUI

/// **What Add Picture… hands the catalogue.**
///
/// The rule under test is that a board's picture belongs to *the board*: the picked file is
/// re-encoded as PNG and renamed for it, so two boards cannot share one `photo.png` and a JPEG is
/// never filed under a `.png` name. The person's own file must survive the trip untouched.
struct BoardPictureFileTests {
    /// A real 4×3 bitmap, drawn rather than embedded, so the test needs no fixture file.
    private func bitmap(width: Int = 4, height: Int = 3) throws -> NSBitmapImageRep {
        try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: width,
            pixelsHigh: height,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ))
    }

    /// The catalogue name is the board's id — the same name the YAML and store use.
    @Test("the stored picture is named for the board")
    func namedForTheBoard() {
        #expect(BoardPictureFile.name(for: "m5stack-core-s3") == "m5stack-core-s3.png")
    }

    /// A JPEG is accepted from anywhere, and what lands is a PNG named for the board — not
    /// `IMG_4821.jpg`, and not JPEG bytes behind a `.png` name.
    @Test("a picked JPEG becomes a PNG named for the board")
    func aPickBecomesTheBoardsPng() throws {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("spire-picture-source-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }

        let picked = folder.appendingPathComponent("IMG_4821.jpg")
        let jpeg = try #require(try bitmap().representation(using: .jpeg, properties: [.compressionFactor: 0.9]))
        try jpeg.write(to: picked)

        let prepared = try #require(BoardPictureFile.prepare(picked, for: "m5stack-core-s3"))
        defer { try? FileManager.default.removeItem(at: prepared.deletingLastPathComponent()) }

        #expect(prepared.lastPathComponent == "m5stack-core-s3.png")
        #expect(
            prepared.deletingLastPathComponent().path != folder.path,
            "the picker must not write into the folder the picture came from"
        )

        let written = try Data(contentsOf: prepared)
        #expect(written.starts(with: [0x89, 0x50, 0x4E, 0x47]), "the stored file is not really a PNG")
        let decoded = try #require(NSBitmapImageRep(data: written))
        #expect(decoded.pixelsWide == 4 && decoded.pixelsHigh == 3, "the picture was resized on the way in")

        #expect(FileManager.default.fileExists(atPath: picked.path), "the person's original was disturbed")
    }

    /// A file that is not an image is refused outright rather than filed as a broken picture.
    @Test("a file that is not an image is refused")
    func notAnImage() throws {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("spire-picture-source-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }

        let notes = folder.appendingPathComponent("notes.png")
        try Data("not a picture at all".utf8).write(to: notes)

        #expect(BoardPictureFile.prepare(notes, for: "m5") == nil)
        #expect(BoardPictureFile.pngData(from: notes) == nil)
    }
}
