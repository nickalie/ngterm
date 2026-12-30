import NgtermCore
import Testing

@testable import NgtermFeatures

/// How each end of a pairing reads, and its way on.
@Suite("a pairing's end")
internal struct PairingEndingTests {
    @Test("a machine paired, or had already, is done; each failure says what to do and offers it")
    internal func ways() {
        let machine = Machine(id: "m1", label: "studio", host: "studio.lan", port: 22, user: "nick", keyId: "k1")
        let ends: [(PairingOutcome, PairingEnding.Way, String)] = [
            (.paired(machine: machine), .open("m1"), "Paired with studio"),
            (.duplicate(label: "studio"), .close, "You already have studio"),
            (.notACode, .newCode, "Not paired"),
            (.codeRefused, .newCode, "Not paired"),
            (.notConfirmed, .newCode, "Not paired"),
            (.hostKeyNotInCode(offered: "SHA256:x"), .newCode, "Not paired"),
            (.hostKeyChanged(offered: "SHA256:x"), .newCode, "Not paired"),
            (.keyRefused, .retry, "Not paired"),
            (.hostKeyNotTrusted, .retry, "Not paired"),
            (.unreachable(reason: "no route"), .retry, "Not paired"),
            (.failed(reason: "no route"), .retry, "Not paired"),
        ]
        for (outcome, way, title) in ends {
            let ending = PairingEnding(outcome, host: "studio.lan")
            #expect(ending.way == way)
            #expect(ending.title == title)
            #expect(ending.isDone == (title != "Not paired"))
        }
    }

    @Test("a failure names the machine and the reason, and shows the key it offered")
    internal func words() {
        let foreign = PairingEnding(.hostKeyNotInCode(offered: "SHA256:x"), host: "studio.lan")
        #expect(foreign.offered == "SHA256:x")
        #expect(foreign.body.hasPrefix("studio.lan offered a host key that the code doesn't name."))
        let away = PairingEnding(.unreachable(reason: "the machine did not answer in time"), host: "studio.lan")
        #expect(away.offered == nil)
        #expect(
            away.body == """
                studio.lan couldn't be reached. The machine did not answer in time. Check that both are on the same \
                network.
                """
        )
        let stopped = PairingEnding(.failed(reason: "the machine closed the connection"), host: "studio.lan")
        #expect(stopped.body == "The pairing stopped. The machine closed the connection.")
        let refused = PairingEnding(.notConfirmed, host: "studio.lan")
        #expect(refused.body == "This device wasn't confirmed on studio.lan. Make a new code there.")
    }

    @Test("the digits show in groups of three, and VoiceOver says each")
    internal func digits() {
        #expect(PairingDigits.grouped("402718") == "402 718")
        #expect(PairingDigits.grouped("4027") == "402 7")
        #expect(PairingDigits.spoken("402718") == "Digits 4 0 2 7 1 8")
    }
}
