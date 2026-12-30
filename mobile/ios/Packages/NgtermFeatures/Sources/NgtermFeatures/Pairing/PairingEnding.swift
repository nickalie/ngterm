import Foundation
import NgtermCore

/// How a pairing's end reads: its title and what to do, the key the machine offered when that is the matter, and the
/// way on.
internal struct PairingEnding: Hashable {
    /// What the page's main button does.
    internal enum Way: Hashable {
        /// Closes the page.
        case close
        /// Takes another code.
        case newCode
        /// Shows the sessions of the machine, by id.
        case open(String)
        /// Pairs once more by the same code.
        case retry
    }

    internal let title: String
    internal let body: String
    internal let way: Way
    internal let offered: String?
    /// Whether the machine is in the list now.
    internal let isDone: Bool

    /// The end `outcome` of a pairing with `host`.
    internal init(_ outcome: PairingOutcome, host: String) {
        switch outcome {
        case .paired(let machine):
            self.init(
                title: String(localized: "Paired with \(machine.label)"),
                body: String(
                    localized: """
                        The machine accepts this device's key. To remove the device later, open Settings, then \
                        Phones, on the machine.
                        """
                ),
                way: .open(machine.id)
            )

        case .duplicate(let label):
            self.init(
                title: String(localized: "You already have \(label)"),
                body: String(localized: "The code is for a machine in your list, so nothing changed."),
                way: .close
            )

        case .notACode:
            self.init(failure: PairingNotACode.message, way: .newCode)

        case .codeRefused:
            self.init(
                failure: String(
                    localized: """
                        \(host) doesn't take this code. It was used, it expired or it was cancelled. Make a new one \
                        there.
                        """
                ),
                way: .newCode
            )

        case .notConfirmed:
            self.init(
                failure: String(localized: "This device wasn't confirmed on \(host). Make a new code there."),
                way: .newCode
            )

        case .keyRefused, .hostKeyNotTrusted, .unreachable, .failed:
            self.init(failure: Self.retryable(outcome, host: host), way: .retry)

        case .hostKeyNotInCode(let offered):
            self.init(
                failure: String(
                    localized: """
                        \(host) offered a host key that the code doesn't name. Something else may have answered at \
                        its address, so ngterm stopped. Make a new code there on a network that you trust.
                        """
                ),
                way: .newCode,
                offered: offered
            )

        case .hostKeyChanged(let offered):
            self.init(
                failure: String(
                    localized: """
                        \(host) offered a different host key from the one it offered before, so ngterm stopped. Make \
                        a new code there on a network that you trust.
                        """
                ),
                way: .newCode,
                offered: offered
            )
        }
    }

    private init(title: String, body: String, way: Way) {
        self.title = title
        self.body = body
        self.way = way
        offered = nil
        isDone = true
    }

    private init(failure body: String, way: Way, offered: String? = nil) {
        title = String(localized: "Not paired")
        self.body = body
        self.way = way
        self.offered = offered
        isDone = false
    }

    // what another try may get past
    private static func retryable(_ outcome: PairingOutcome, host: String) -> String {
        switch outcome {
        case .keyRefused:
            String(
                localized: """
                    \(host) took the code, but doesn't accept this device's key. Try again; if it keeps failing, \
                    check its ssh server.
                    """
            )

        case .hostKeyNotTrusted:
            String(localized: "You didn't trust the host key of \(host), so nothing was added.")

        case .unreachable(let reason):
            String(
                localized: """
                    \(host) couldn't be reached. \(Sentence.of(reason)) Check that both are on the same network.
                    """
            )

        case .failed(let reason):
            String(localized: "The pairing stopped. \(Sentence.of(reason))")

        default:
            ""
        }
    }
}
