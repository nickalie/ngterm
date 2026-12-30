import NgtermCore
import Testing

/// The words the app shows for the core's failures: a call's, and a key's that couldn't be made or imported.
@Suite("the core's failures in words")
internal struct ErrorReasonTests {
    @Test(
        "a call's failure reads as one sentence, with no id in it",
        arguments: [
            (MobileError.Unreachable(reason: "the machine is far away"), "The machine is far away."),
            (MobileError.Remote(reason: "the session has ended on box"), "The session has ended on box."),
            (MobileError.Cancelled, "This was cancelled."),
            (MobileError.Stopped, "The app must restart to do this."),
            (MobileError.NotConnected(machineId: "m1"), "The machine is not connected."),
            (MobileError.NotListed(sessionId: "s1"), "The session is no longer in the machine's list."),
        ]
    )
    internal func callFailure(error: MobileError, reason: String) {
        #expect(error.reason == reason)
    }

    @Test(
        "a key's failure says why it couldn't be made, imported or exported",
        arguments: [
            (KeyError.PassphraseRequired, "the key is protected by a passphrase"),
            (KeyError.WrongPassphrase, "the passphrase doesn't open the key"),
            (KeyError.PassphraseTooShort(minimum: 8), "the passphrase needs at least 8 characters"),
            (KeyError.Invalid(reason: "not a key"), "not a key"),
        ]
    )
    internal func keyFailure(error: KeyError, reason: String) {
        #expect(error.reason == reason)
    }
}
