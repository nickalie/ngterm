import Foundation
import NgtermPlatform

extension AppKey {
    /// Where the key came from, in words.
    internal var origin: String {
        isImported ? String(localized: "Imported") : String(localized: "Created on this device")
    }
}
