import NgtermCore
import NgtermDesign

/// What a machine's sessions screen says of its catalog stream while the list does not follow the machine live.
///
/// It is upstream's `windowNotice`, on the phone: connecting, stopped with why and that it tries again, or
/// refused with why. The machine's link is up all the while, so the words name the live list, not the machine.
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
            message = String(localized: "Live updates stopped")
            note = String(localized: "\(Sentence.of(reason, keeping: machine)) Trying again.")

        case .refused(let reason):
            tone = .attention
            message = String(localized: "The list doesn't update live")
            note = Sentence.of(reason, keeping: machine)
        }
    }
}
