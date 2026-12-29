import Foundation

/// The name a machine lists this device under: in its `authorized_keys`, so with no spaces and no quotes
/// (mobile/android's `PhoneName`).
public enum PhoneName {
    /// The name of a device that says none.
    public static let fallback = "ios"

    // the machine cuts it there (ngterm-core's phones/lines.rs)
    private static let limit = 64
    private static let quotes: Set<Unicode.Scalar> = [
        "\"", "'", "`", "\u{2018}", "\u{2019}", "\u{201C}", "\u{201D}",
    ]

    /// What a machine keeps of `typed`, so the field shows the name that its list will show.
    public static func clean(_ typed: String) -> String {
        var kept = String.UnicodeScalarView()
        kept.append(contentsOf: typed.unicodeScalars.filter(isKept).prefix(limit))
        return String(kept)
    }

    /// The name made of the device's `model`.
    public static func ofModel(_ model: String) -> String {
        let words = model.split { character in
            !(character.isASCII && (character.isLetter || character.isNumber || "._-".contains(character)))
        }
        let name = words.joined(separator: "-").trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return name.isEmpty ? fallback : name
    }

    private static func isKept(_ scalar: Unicode.Scalar) -> Bool {
        let properties = scalar.properties
        return !properties.isWhitespace && properties.generalCategory != .control
            && properties.generalCategory != .format && !quotes.contains(scalar)
    }
}
