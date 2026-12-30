import Foundation

/// The one place that makes a sentence of a reason of the core's (mobile/android's `sentence`).
///
/// The core gives its reasons in lower case with no stop: "the machine did not answer in time".
public enum Sentence {
    private static let errorNumber = #"\s*\(os error \d+\)"#
    // a word of prose: `nick@box`, `build-01` and `ngtermctl:` are names, and stay as they are
    private static let plainWord = #"^\p{Ll}+(?=[\s,.]|$)"#
    private static let stops = ".!?…"

    /// The `reason` as a screen shows it, alone or after another sentence.
    ///
    /// It gets a capital first and a stop at its end, and loses the system's error number. A reason that starts with
    /// `name` keeps the case of that name.
    public static func of(_ reason: String, keeping name: String = "") -> String {
        let words =
            reason
            .replacingOccurrences(of: errorNumber, with: "", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard let last = words.last else {
            return words
        }
        let kept = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let isNamed = !kept.isEmpty && words.hasPrefix(kept)
        let isProse = !isNamed && words.range(of: plainWord, options: .regularExpression) != nil
        let opened = isProse ? words.prefix(1).uppercased() + words.dropFirst() : words
        return stops.contains(last) ? opened : opened + "."
    }
}
