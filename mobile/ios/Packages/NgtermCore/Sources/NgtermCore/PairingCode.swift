import NgtermCoreBindings

/// What the scanned code or opened link `text` says about its machine; `nil` when it is no pairing code of an ngterm
/// machine (crates/ngterm-mobile, pairing.rs's `read_pairing_code`).
public func readPairingCode(_ text: String) -> PairingOffer? {
    NgtermCoreBindings.readPairingCode(text: text)
}

/// What the app says about the scanned or pasted `text` when it is a pairing code of agterm; `nil` for any other text
/// (crates/ngterm-mobile, peer.rs's `agterm_code_note`).
public func agtermCodeNote(_ text: String) -> String? {
    NgtermCoreBindings.agtermCodeNote(text: text)
}
