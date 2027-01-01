import NgtermCore
import Testing

@testable import NgtermFeatures

/// What the sheet over a session may show: its prompt while the user can see the session, nothing over one out of
/// sight, and in the background only what was up already.
@MainActor
@Suite("what the sheet over a session shows")
internal struct AskPresenceTests {
    private static let key = SessionKey(machineId: "m1", sessionId: "s1")
    private static let ask = SessionPrompt.ask(OpenAsk(key: key, ask: TestAsks.plain()))
    private static let pick = SessionPrompt.pick(OpenPick(key: key, pick: TestPicks.pick()))
    private static let draft = SessionPrompt.compose(
        Composer(pane: PaneRef(machineId: "m1", sessionId: "s1", paneId: "P1"), drafts: ComposeDrafts())
    )
    private static let prompts = [ask, pick, draft]

    private static func presence(isVisible: Bool, isInBackground: Bool) -> AskPresence {
        let presence = AskPresence()
        presence.isVisible = isVisible
        presence.isInBackground = isInBackground
        return presence
    }

    @Test("a session on screen shows its first prompt, in place of the one before")
    internal func onScreen() {
        let presence = Self.presence(isVisible: true, isInBackground: false)
        #expect(presence.isShown)
        for prompt in Self.prompts {
            #expect(presence.prompt(first: prompt, shown: nil) == prompt)
            #expect(presence.prompt(first: nil, shown: prompt) == nil)
        }
        #expect(presence.prompt(first: Self.ask, shown: Self.draft) == Self.ask)
    }

    @Test("a session out of sight opens no sheet and keeps none, and its prompt opens as it comes back")
    internal func outOfSight() {
        let presence = Self.presence(isVisible: false, isInBackground: false)
        #expect(!presence.isShown)
        for prompt in Self.prompts {
            #expect(presence.prompt(first: prompt, shown: nil) == nil)
            #expect(presence.prompt(first: prompt, shown: prompt) == nil)
        }
        presence.isVisible = true
        #expect(presence.prompt(first: Self.ask, shown: nil) == Self.ask)
    }

    @Test("the background keeps the sheet that is up, opens no other, and the return opens what came meanwhile")
    internal func background() {
        let presence = Self.presence(isVisible: true, isInBackground: true)
        #expect(!presence.isShown)
        for prompt in Self.prompts {
            #expect(presence.prompt(first: prompt, shown: prompt) == prompt)
            #expect(presence.prompt(first: prompt, shown: nil) == nil)
        }
        #expect(presence.prompt(first: Self.ask, shown: Self.draft) == nil)
        #expect(presence.prompt(first: nil, shown: nil) == nil)
        presence.isInBackground = false
        #expect(presence.prompt(first: Self.ask, shown: nil) == Self.ask)
        presence.isInBackground = true
        presence.isVisible = false
        #expect(presence.prompt(first: Self.ask, shown: Self.ask) == nil)
    }
}
