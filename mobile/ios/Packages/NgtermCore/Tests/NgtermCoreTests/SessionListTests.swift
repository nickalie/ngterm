import NgtermCore
import NgtermCoreFakes
import Testing

/// The linked core's session lists and its reader of pairing codes, through the facade.
@Suite("the session lists")
internal struct SessionListTests {
    private static func listed(_ id: String, since: Int64? = nil, waits: Bool = false) -> ListedSession {
        ListedSession(
            id: id,
            parent: nil,
            name: id,
            cwd: "/srv",
            context: nil,
            status: nil,
            statusSinceMs: since,
            waits: waits
        )
    }

    @Test("the recent filter keeps the sessions that wait or changed lately, and is off by default")
    internal func recentFilter() {
        let sessions = [
            Self.listed("asks", waits: true), Self.listed("new", since: 100), Self.listed("old", since: 99),
        ]
        let all = shownSessions(machineId: "m1", sessions: sessions, query: "", collapsed: [])
        #expect(all.map(\.id) == ["asks", "new", "old"])
        let recent = shownSessions(machineId: "m1", sessions: sessions, query: "", collapsed: [], recentSinceMs: 100)
        #expect(recent.map(\.id) == ["asks", "new"])
    }

    @Test("the sessions that wait are listed from all machines")
    internal func waitingOnAllMachines() {
        var blocked = fakeSession(id: "s1")
        blocked.status = "blocked"
        #expect(sessionWaits(blocked))
        #expect(!sessionWaits(fakeSession(id: "s2")))
        let rows = waitingSessions([
            MachineSessions(machineId: "m1", machineLabel: "box", sessions: [fakeSession(id: "s2"), blocked]),
            MachineSessions(machineId: "m2", machineLabel: "desk", sessions: [blocked]),
        ])
        #expect(rows.map(\.machineLabel) == ["box", "desk"])
        #expect(rows.map(\.session.id) == ["s1", "s1"])
    }

    @Test("a text that is no pairing code reads as none")
    internal func noPairingCode() {
        #expect(readPairingCode("https://example.com") == nil)
    }

    @Test("a pairing code of agterm gets the core's note, and no other text does")
    internal func agtermPairingCode() {
        let fields = "h=box.lan&u=me&fp=SHA256:\(String(repeating: "A", count: 43))"
        let note = "This is a pairing code of agterm, not of ngterm. Add the machine by its address."
        #expect(agtermCodeNote("agterm://host?\(fields)") == note)
        #expect(readPairingCode("agterm://host?\(fields)") == nil)
        for text in ["ngterm://host?\(fields)", "agterm://host?h=box.lan", "https://example.com", ""] {
            #expect(agtermCodeNote(text) == nil)
        }
    }
}
