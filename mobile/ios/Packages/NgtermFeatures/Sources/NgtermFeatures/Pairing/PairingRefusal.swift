/// Why the last text started no pairing.
internal struct PairingRefusal: Hashable {
    /// A text that is no pairing code.
    internal static let notACode = Self(note: nil, number: 0)

    /// The core's sentence about a code of agterm; `nil` for a text that is no code.
    internal let note: String?
    /// Tells one code of agterm from the next, which VoiceOver says again.
    internal let number: Int

    /// What the page and VoiceOver say.
    internal var message: String {
        note ?? PairingNotACode.message
    }
}
