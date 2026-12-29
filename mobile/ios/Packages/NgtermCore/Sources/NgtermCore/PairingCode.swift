import NgtermCoreBindings

/// What the scanned code or opened link `text` says about its machine; `nil` when it is no pairing code of an ngterm
/// machine (crates/ngterm-mobile, pairing.rs's `read_pairing_code`).
public func readPairingCode(_ text: String) -> PairingOffer? {
    NgtermCoreBindings.readPairingCode(text: text)
}
