import NgtermCore

/// Where the pairing page stands.
internal enum PairingStage: Hashable {
    /// It waits for a code; `isRefused` when the last text was no pairing code.
    case code(isRefused: Bool)
    /// The pairing with the machine of `offer` ended as `outcome`.
    case ended(offer: PairingOffer, outcome: PairingOutcome)
    /// It pairs with the machine of `offer`, whose unknown `hostKey` waits for the user's answer when there is one.
    case running(offer: PairingOffer, step: PairingStep, hostKey: String?)
}
