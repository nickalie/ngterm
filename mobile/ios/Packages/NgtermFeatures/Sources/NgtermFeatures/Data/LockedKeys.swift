import Foundation
import NgtermCore
import Synchronization

/// The app's vault as the core reads it, remembering which keys the device would not open (mobile/android's
/// `LockedKeys`): it can refuse one while it is locked, and the connect that asked for it fails for good.
public final class LockedKeys: KeyVault {
    private let vault: any KeyVault
    private let refused = Mutex<Set<String>>([])

    /// The keys of `vault`.
    public init(_ vault: any KeyVault) {
        self.vault = vault
    }

    /// The private key bytes of `keyId`, as the vault hands them over.
    public func load(keyId: String) throws(VaultError) -> Data {
        do {
            let key = try vault.load(keyId: keyId)
            refused.withLock { _ = $0.remove(keyId) }
            return key
        } catch {
            if case .Unavailable = error {
                refused.withLock { _ = $0.insert(keyId) }
            }
            throw error
        }
    }

    /// The keys refused since the last call.
    internal func take() -> Set<String> {
        refused.withLock { refused in
            defer { refused = [] }
            return refused
        }
    }

    deinit {
        // nothing to release: the vault is the platform's
    }
}
