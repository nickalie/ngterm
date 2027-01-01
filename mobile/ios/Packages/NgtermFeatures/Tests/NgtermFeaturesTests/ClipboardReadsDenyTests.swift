import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// What the user's Deny of a clipboard read counts for (mobile/android's `ClipboardReadsTest`): the clip its prompt
/// showed, in that terminal, until the clipboard holds a new one or the terminal's connection ends.
@MainActor
@Suite("the clipboard reads after a Deny")
internal struct ClipboardReadsDenyTests {
    private static let copied = ClipboardPart(mime: "text/plain", data: Data("copied text".utf8))

    private let test = TestGraph()
    private let pane = PaneRef(machineId: "m1", sessionId: "s1", paneId: "P1")
    private let sibling = PaneRef(machineId: "m1", sessionId: "s2", paneId: "P2")

    private var reads: ClipboardReads {
        test.graph.clipboardReads
    }

    private var waiting: [UInt64] {
        reads.pending.map(\.readId)
    }

    private func request(
        _ id: UInt64,
        pane: PaneRef? = nil,
        listOnly: Bool = false,
        granted: Bool = false
    ) async {
        await emit(
            .clipboardReadRequest(
                pane: pane ?? self.pane,
                readId: id,
                clipboard: .standard,
                listOnly: listOnly,
                mimes: listOnly ? [] : ["text/plain"],
                list: listOnly,
                granted: granted,
                canRemember: granted
            )
        )
    }

    private func emit(_ event: MobileEvent) async {
        test.core.emit(event)
        await test.settled()
    }

    // the user denies the read whose prompt shows
    private func deny() throws {
        reads.deny(try #require(reads.pending.first))
    }

    private func allowed(_ contents: [ClipboardPart] = [], available: [String] = []) -> ClipboardReply {
        .allow(contents: contents, available: available, remember: false)
    }

    private func answers() -> [FakeCall] {
        test.core.calls.filter { $0.method == "answerClipboardRead" }
    }

    private func answer(_ id: UInt64, _ reply: ClipboardReply) -> FakeCall {
        FakeCall("answerClipboardRead", [pane.machineId, pane.sessionId, pane.paneId, id, reply])
    }

    @Test("a denied clip is refused to its terminal unasked, until the clipboard holds a new one")
    internal func sameClip() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        await request(1)
        _ = reads.preview(try #require(reads.pending.first))
        try deny()
        await request(2)
        await request(3, granted: true)
        #expect(waiting.isEmpty, "no question for the same clip")
        #expect(answers() == [answer(1, .deny), answer(2, .deny), answer(3, .deny)])
        #expect(test.clipboard.reads == 1, "a refused read takes no data")
        await request(4, pane: sibling)
        #expect(waiting == [4], "another terminal asks")
        test.clipboard.held = "copied text"
        await request(5)
        #expect(waiting == [4, 5], "a new clip asks, also with the same content")
    }

    @Test("a denied sensitive clip is refused on an always-allowed machine, and the machine stays allowed")
    internal func sensitive() async throws {
        defer { test.remove() }
        await request(1)
        reads.allowAlways(try #require(reads.pending.first))
        test.clipboard.held = "copied text"
        test.clipboard.isSensitive = true
        await request(2)
        try deny()
        await request(3)
        #expect(waiting.isEmpty)
        #expect(answers() == [answer(1, allowed()), answer(2, .deny), answer(3, .deny)])
        test.clipboard.isSensitive = false
        await request(4)
        #expect(answers().last == answer(4, allowed([Self.copied])))
    }

    @Test("a listing of a denied clip is still answered")
    internal func listing() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        await request(1)
        try deny()
        await request(2, listOnly: true)
        #expect(answers().last == answer(2, allowed(available: ["text/plain"])))
    }

    @Test("a Deny answers the terminal's reads of that clip already waiting")
    internal func alreadyWaiting() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        await request(1)
        await request(2)
        await request(3, pane: sibling)
        try deny()
        #expect(waiting == [3], "another terminal's read still asks")
        #expect(answers() == [answer(1, .deny), answer(2, .deny)])
    }

    @Test("a Deny counts for the clip its prompt showed, not for a later one")
    internal func shownClip() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        await request(1)
        await request(2)
        _ = reads.preview(try #require(reads.pending.first))
        test.clipboard.held = "copied later"
        try deny()
        #expect(waiting == [2], "the waiting read is of the new clip")
        await request(3)
        #expect(waiting == [2, 3])
        #expect(answers() == [answer(1, .deny)])
    }

    @Test("a refusal the user didn't make counts for no later read")
    internal func notTheUsers() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        await request(1)
        reads.denyAll()
        await request(2)
        #expect(waiting == [2], "the app went to the background")
        let gone = try #require(reads.pending.first)
        await emit(.clipboardReadDismiss(pane: pane, readId: 2))
        reads.deny(gone)
        await request(3)
        #expect(waiting == [3], "the core took the read back")
        #expect(answers() == [answer(1, .deny)])
    }

    @Test("a Deny ends with the terminal's connection")
    internal func connection() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        let ends: [MobileEvent] = [
            .paneAttached(pane: pane), .paneEnded(pane: pane, end: .exited(code: 0, signal: nil)),
        ]
        for (index, end) in ends.enumerated() {
            await request(UInt64(index))
            #expect(waiting == [UInt64(index)])
            try deny()
            await emit(end)
        }
        await request(9)
        #expect(waiting == [9])
    }

    @Test("Always allow on the machine, and Ask again for it, forget a Deny")
    internal func machineAnswers() async throws {
        defer { test.remove() }
        test.clipboard.held = "copied text"
        await request(1)
        try deny()
        await request(2, pane: sibling)
        reads.allowAlways(try #require(reads.pending.first))
        await request(3)
        #expect(answers().last == answer(3, allowed([Self.copied])))
        test.clipboard.isSensitive = true
        await request(4)
        try deny()
        try reads.revoke("m1")
        await request(5)
        #expect(waiting == [5])
    }
}
