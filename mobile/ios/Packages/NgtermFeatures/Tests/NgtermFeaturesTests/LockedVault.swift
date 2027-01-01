import Foundation
import NgtermCore
import Synchronization

/// A vault the device can be locked over: it refuses every key while ``isLocked``.
internal final class LockedVault: KeyVault {
    private let locked = Mutex(false)

    /// Whether the device is locked.
    internal var isLocked: Bool {
        get { locked.withLock { $0 } }
        set { locked.withLock { $0 = newValue } }
    }

    internal func load(keyId: String) throws(VaultError) -> Data {
        if isLocked {
            throw .Unavailable(reason: "the device is locked")
        }
        guard keyId != "gone" else {
            throw .Missing(keyId: keyId)
        }
        return Data(keyId.utf8)
    }

    deinit {
        // nothing to release
    }
}
