import Testing

@testable import NgtermFeatures

/// When Settings' stack can take new pages: only while the page at its top is up.
@MainActor
@Suite("settings' stack of pages")
internal struct SettingsNavigationTests {
    private let navigation = SettingsNavigation(diagnostics: Diagnostics())

    private func screen(of page: SettingsPage?, isUp: Bool) {
        navigation.screen(of: page, isUp: isUp) { false }
    }

    @Test("the stack is settled when the form is up, and not before")
    internal func form() {
        #expect(!navigation.isSettled)
        screen(of: nil, isUp: true)
        #expect(navigation.isSettled)
        screen(of: nil, isUp: false)
        #expect(!navigation.isSettled)
    }

    @Test("a push settles when its page is up, and a pop when the form is up again")
    internal func pushAndPop() {
        screen(of: nil, isUp: true)
        navigation.path.append(.importKey)
        #expect(!navigation.isSettled, "the form is still up, and it is not the top")
        screen(of: nil, isUp: false)
        screen(of: .importKey, isUp: true)
        #expect(navigation.isSettled)

        screen(of: .importKey, isUp: false)
        #expect(!navigation.isSettled)
        navigation.path = []
        screen(of: nil, isUp: true)
        #expect(navigation.isSettled)
    }

    @Test("a page that goes after the next one came leaves the stack settled")
    internal func replaced() {
        navigation.path = [.publicKey("old")]
        screen(of: .publicKey("old"), isUp: true)
        navigation.path = [.publicKey("new")]
        #expect(!navigation.isSettled)
        screen(of: .publicKey("new"), isUp: true)
        screen(of: .publicKey("old"), isUp: false)
        #expect(navigation.isSettled)
    }

    @Test("a Back that has begun is known before the screen says that it goes")
    internal func leaving() {
        #expect(!navigation.isTopLeaving)
        screen(of: nil, isUp: true)
        #expect(!navigation.isTopLeaving)
        navigation.screen(of: nil, isUp: true) { true }
        #expect(navigation.isTopLeaving)
        #expect(navigation.isSettled, "the screen hasn't said it yet")
    }
}
