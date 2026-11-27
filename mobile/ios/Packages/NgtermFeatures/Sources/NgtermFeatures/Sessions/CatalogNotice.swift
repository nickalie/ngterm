import NgtermCore
import NgtermDesign

/// What a machine's sessions screen says of its catalog stream while the list does not follow the machine live.
///
/// It is upstream's `windowNotice`, on the phone: connecting, disconnected with why and that it retries, or refused
/// with why. The machine's link is up all the while, so the words name the live list, not the machine.
public struct CatalogNotice: Hashable, Sendable {
    /// The banner's tone.
    public let tone: StatusTone
    /// What is wrong.
    public let message: String
    /// Why, in the core's words, or what the list shows meanwhile.
    public let note: String

    /// The notice for `state` on the machine named `machine`; `nil` while the list follows it live.
    public init?(_ state: CatalogState, machine: String) {
        switch state {
        case .connected:
            return nil

        case .connecting:
            tone = .connecting
            message = String(localized: "Connecting the live list")
            note = String(localized: "Changes on \(machine) show here once it connects.")

        case .disconnected(let reason):
            tone = .offline
            message = String(localized: "The live list is disconnected")
            note = String(localized: "\(Self.sentence(Self.capitalized(reason, keeping: machine))) Retrying.")

        case .refused(let reason):
            tone = .attention
            message = String(localized: "The list doesn't update live")
            note = Self.sentence(reason)
        }
    }

    // a reason that starts with the machine's name keeps the case of that name
    private static func capitalized(_ reason: String, keeping machine: String) -> String {
        let name = machine.trimmingCharacters(in: .whitespacesAndNewlines)
        if !name.isEmpty, reason.hasPrefix(name) {
            return reason
        }
        return reason.prefix(1).uppercased() + reason.dropFirst()
    }

    // the core's reason as a sentence of its own
    private static func sentence(_ text: String) -> String {
        guard let last = text.last, !".!?".contains(last) else {
            return text
        }
        return text + "."
    }
}
