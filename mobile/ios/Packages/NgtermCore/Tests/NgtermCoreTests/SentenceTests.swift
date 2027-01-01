import NgtermCore
import Testing

/// How a reason of the core's reads on a screen (mobile/android's `ConnectionsTest`).
@Suite("a reason as a sentence")
internal struct SentenceTests {
    @Test(
        "a reason gets a capital and a stop, and loses the system's number; a name stays as it is",
        arguments: [
            ("the machine did not answer in time", "The machine did not answer in time."),
            ("the machine was not found on the network", "The machine was not found on the network."),
            ("Connection refused (os error 111)", "Connection refused."),
            ("busy, try later", "Busy, try later."),
            ("is it on?", "Is it on?"),
            ("The list is old.", "The list is old."),
            ("nick@box refused the key", "nick@box refused the key."),
            ("build-01 gave no answer", "build-01 gave no answer."),
            ("ngtermctl: not found", "ngtermctl: not found."),
            (" the pane is busy\n", "The pane is busy."),
            ("", ""),
        ]
    )
    internal func sentence(reason: String, shown: String) {
        #expect(Sentence.of(reason) == shown)
        #expect(Sentence.of(shown) == shown, "a sentence stays as it is")
    }

    @Test("a reason that starts with the machine's name keeps its case, and a blank name changes nothing")
    internal func named() {
        #expect(Sentence.of("nas gave no answer", keeping: "nas") == "nas gave no answer.")
        #expect(Sentence.of("the machine gave no answer", keeping: "nas") == "The machine gave no answer.")
        #expect(Sentence.of("the machine gave no answer", keeping: " ") == "The machine gave no answer.")
    }
}
