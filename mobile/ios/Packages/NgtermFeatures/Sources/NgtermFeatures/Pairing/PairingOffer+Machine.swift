import NgtermCore
import NgtermPlatform

extension PairingOffer {
    /// The machine the code names, with no key of its own yet, for the pages that show one.
    internal var machine: StoredMachine {
        StoredMachine(id: "", label: "", host: host, port: port, user: user, keyId: "")
    }
}
