import Foundation
import Testing

@testable import NgtermFeatures

/// Which of a machine's sessions screen's bodies keep the list in place, and what shows over it.
@MainActor
@Suite("the sessions screen's list and its panel")
internal struct SessionsListingTests {
    @Test("the reading, none and the sessions keep the list; a panel says what is under way or that there are none")
    internal func listed() {
        #expect(SessionsListing(.reading, isCreating: false)?.panel == .reading)
        #expect(SessionsListing(.empty(failure: nil), isCreating: false)?.panel == .empty(failure: nil))
        #expect(SessionsListing(.empty(failure: "timed out"), isCreating: false)?.panel == .empty(failure: "timed out"))
        #expect(SessionsListing(.empty(failure: "timed out"), isCreating: true)?.panel == .creating)
        let body = SessionsBody.sessions(attached: [], topLevel: [], others: [], failure: "timed out")
        let sessions = SessionsListing(body, isCreating: true)
        #expect(sessions != nil)
        #expect(sessions?.panel == nil)
        #expect(sessions?.failure == "timed out")
    }

    @Test("a failed first listing keeps the list, with the problem over it")
    internal func failedFirstListing() {
        let failed = SessionsBody.listFailed(reason: "timed out")
        #expect(SessionsListing(failed, isCreating: false)?.panel == .problem(failed))
        let missing = SessionsBody.missingCli(reason: "ngtermctl: not found")
        #expect(SessionsListing(missing, isCreating: false)?.panel == .problem(missing))
    }

    @Test("what shows instead of the list has no list under it")
    internal func notListed() {
        let bodies: [SessionsBody] = [
            .connecting,
            .hostKeyChanged,
            .notConnected(isDeviceOffline: false),
            .reconnecting(retryAt: Date(timeIntervalSince1970: 42)),
            .unreachable(reason: "refused"),
        ]
        for body in bodies {
            #expect(SessionsListing(body, isCreating: false) == nil, "\(body)")
        }
    }
}
