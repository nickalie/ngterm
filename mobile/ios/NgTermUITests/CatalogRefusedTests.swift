import XCTest

/// A headless machine whose catalog is refused, on the fake core: `edge-01` (the app's `FakeCatalogWorld`).
///
/// Its sessions screen says "The list doesn't update live" over its plain listing, with the core's reason in the
/// host's own case. A real machine cannot give this state: `CatalogOnAMachineTests` covers the others.
internal final class CatalogRefusedTests: XCTestCase {
    private static let label = "edge-01"
    private static let refusal = "edge-01 runs an ngterm without a catalog; a live session list needs ngterm-headless."

    @MainActor
    internal func testARefusedCatalogSaysTheListDoesNotUpdateLive() throws {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-catalog-refused"], for: self)
        FakeApp.showMachines(in: app)
        FakeApp.expectRow(Self.label, reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-\(Self.label)"].firstMatch.tap()

        let banner = app.descendants(matching: .any)
            .matching(
                NSPredicate(
                    format: "identifier == %@ AND label CONTAINS %@",
                    "sessions-catalog",
                    "The list doesn't update live"
                )
            )
            .firstMatch
        FakeApp.expect(banner, "the refused banner")
        let said = banner.label
        XCTAssertTrue(said.contains(Self.refusal), "the banner does not give the reason as the core says it: \(said)")
        XCTAssertFalse(said.contains("Trying again"), "a refused list says it tries again: \(said)")
        FakeApp.expect(app.descendants(matching: .any)["session-build"].firstMatch, "the plain listing's row")
        FakeApp.attachScreen("catalog-refused")
        try FakeApp.audit(app)
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
