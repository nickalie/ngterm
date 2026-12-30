import XCTest

/// A held question answered from the machines' list on the fake core: Needs you, the sheet, an answer that got no
/// reply and goes again, and the session gone from Needs you.
internal final class QuestionTests: XCTestCase {
    private static let question = "Where should it go?"

    @MainActor
    private func openQuestion() -> XCUIApplication {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-question"], for: self)
        FakeApp.showMachines(in: app)
        let row = app.buttons["waiting-docs-site"]
        FakeApp.expect(row, "the session under Needs you")
        XCTAssertTrue(row.label.contains("Asks: \(Self.question)"), "VoiceOver says the question: \(row.label)")
        row.tap()
        FakeApp.expect(app.staticTexts[Self.question], "the question's sheet")
        return app
    }

    @MainActor
    internal func testAQuestionIsAnsweredFromTheMachinesList() throws {
        let app = openQuestion()
        XCTAssertTrue(app.staticTexts["From docs-site"].exists)
        XCTAssertTrue(app.staticTexts["The tests passed on main."].exists)
        try FakeApp.auditSheet(app)

        app.buttons["ask-button-deploy"].tap()
        let unsent = FakeApp.element(containing: "The machine didn't answer.", in: app)
        FakeApp.expect(unsent, "the answer with no reply")
        // Return in the field presses the default button
        E2EMachine.fill("ask-answer", with: "staging\n", in: app)
        FakeApp.expectGone(app.staticTexts[Self.question], "the question's sheet")
        FakeApp.expectGone(app.buttons["waiting-docs-site"], "the session under Needs you")
    }

    @MainActor
    internal func testClosingTheSheetLeavesTheQuestionAndOpenSessionShowsItsSession() {
        let app = openQuestion()
        app.buttons["question-close"].tap()
        FakeApp.expectGone(app.staticTexts[Self.question], "the question's sheet")
        let row = app.buttons["waiting-docs-site"]
        FakeApp.expect(row, "the question still waiting")
        row.tap()
        let open = app.buttons["question-open-session"]
        FakeApp.expect(open, "Open session")
        open.tap()
        FakeApp.expect(app.descendants(matching: .any)["session-title"].firstMatch, "the session view")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
