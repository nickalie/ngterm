import Foundation
import Testing
import UniformTypeIdentifiers

@testable import NgtermFeatures

/// What Attach a file hands to the composer: a file under its own name, read no further than an upload takes, and a
/// photo under a name for its kind.
@MainActor
@Suite("picked files")
internal struct PickedFileTests {
    private static func file(named name: String) -> URL {
        FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString)-\(name)")
    }

    @Test("a file keeps its name and its size, and is read whole")
    internal func whole() async throws {
        let url = Self.file(named: "notes.txt")
        defer { try? FileManager.default.removeItem(at: url) }
        let bytes = Data("ship it".utf8)
        try bytes.write(to: url)
        let picked = AttachButton.picked(url)
        #expect(picked.name == url.lastPathComponent)
        #expect(picked.size == bytes.count)
        #expect(try await picked.read() == bytes)
    }

    @Test("a file over the cap is read one byte past it, so it can be refused")
    internal func tooLarge() async throws {
        let url = Self.file(named: "video.mov")
        defer { try? FileManager.default.removeItem(at: url) }
        #expect(FileManager.default.createFile(atPath: url.path(), contents: nil))
        // a sparse file, so it takes no room
        let handle = try FileHandle(forWritingTo: url)
        try handle.truncate(atOffset: UInt64(ChatUpload.cap) * 2)
        try handle.close()
        let picked = AttachButton.picked(url)
        #expect(picked.size == ChatUpload.cap * 2)
        #expect(try await picked.read().count == ChatUpload.cap + 1)
    }

    @Test("a file gone since it was picked fails the read")
    internal func gone() async {
        let picked = AttachButton.picked(Self.file(named: "gone.txt"))
        #expect(picked.size == nil)
        await #expect(throws: (any Error).self) {
            try await picked.read()
        }
    }

    @Test("a photo or a video, which has no file name, is named for its kind")
    internal func media() {
        #expect(AttachButton.name(of: .png) == "photo.png")
        #expect(AttachButton.name(of: .quickTimeMovie) == "video.mov")
        #expect(AttachButton.name(of: nil) == "photo.jpg")
    }
}
