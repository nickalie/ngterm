import NgtermCore

/// Where the pairing page stands.
internal enum PairingStage: Hashable {
    /// It waits for a code; `refusal` when the last text was no pairing code of ngterm.
    case code(refusal: PairingRefusal?)
    /// The pairing with the machine of `offer` ended as `outcome`.
    case ended(offer: PairingOffer, outcome: PairingOutcome)
    /// It pairs with the machine of `offer`; its login waits for the user on `question` when there is one.
    case running(offer: PairingOffer, step: PairingStep, question: ConnectPrompt?)
}
