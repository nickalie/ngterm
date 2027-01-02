import XCTest

/// Probe 2632: the steps near which the iPad app does not get idle, many times, with a dump of the app at a stall and
/// at the same steps with no stall.
internal final class IdleProbeTests: XCTestCase {
    private static let environment = ProcessInfo.processInfo.environment
    private static let folder = URL(filePath: environment["PROBE_DIR"] ?? NSTemporaryDirectory())
    private static let seconds = Double(environment["PROBE_SECONDS"] ?? "") ?? 1_500
    private static let variants = (environment["PROBE_VARIANTS"] ?? "base").split(separator: ",").map(String.init)
    private static let isStressed = environment["PROBE_STRESS"] == "1"
    // an idle wait that times out takes 60 s
    private static let stall: TimeInterval = 50
    private static let visits = 8
    private static let rounds = 3

    private var stalls = 0
    private var hasStalled = false

    private func log(_ line: String) {
        let file = Self.folder.appending(path: "steps.txt")
        let text = Data("\(Date.now.timeIntervalSince1970) \(line)\n".utf8)
        if let handle = try? FileHandle(forWritingTo: file) {
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: text)
            try? handle.close()
        } else {
            try? text.write(to: file)
        }
    }

    // asks the watcher on the Mac for a dump, and waits until it is there
    @MainActor
    private func dump(_ label: String) {
        let done = Self.folder.appending(path: "done-\(label)").path
        try? Data().write(to: Self.folder.appending(path: "request-\(label)"))
        let end = Date.now.addingTimeInterval(360)
        while !FileManager.default.fileExists(atPath: done), Date.now < end {
            _ = XCTWaiter.wait(for: [XCTestExpectation(description: "the dump")], timeout: 1)
        }
    }

    @MainActor
    private func step(_ name: String, _ control: String?, _ body: () -> Void) {
        guard !hasStalled else {
            return
        }
        let start = Date.now
        body()
        let took = Date.now.timeIntervalSince(start)
        log("step \(name) \(took)")
        if took > Self.stall {
            hasStalled = true
            stalls += 1
            log("STALL \(name)")
            dump("stall-\(stalls)")
        } else if let control {
            dump("control-\(control)")
        }
    }

    @MainActor
    private func visit(_ app: XCUIApplication, isControl: Bool) {
        let open = app.buttons["import-key"]
        let key = app.textViews["private-key"]
        let secret = app.secureTextFields["passphrase"]
        let action = app.buttons["import-key-action"]
        step("open", isControl ? "symbols" : nil) { open.tap() }
        step("key-tap", isControl ? "key-keyboard" : nil) { key.tap() }
        step("key-type", nil) { key.typeText("x") }
        for round in 0..<Self.rounds {
            let isHeld = isControl && round == 0
            step("secret-tap", isHeld ? "secret-keyboard" : nil) { secret.tap() }
            step("secret-return", isHeld ? "after-return" : nil) { secret.typeText("not-the-passphrase\n") }
            step("action", isHeld ? "after-action" : nil) { action.tap() }
        }
        step("back", nil) { app.navigationBars["Import a key"].buttons.element(boundBy: 0).tap() }
    }

    @MainActor
    internal func testTheImportPageManyTimes() {
        executionTimeAllowance = 3_300
        let options = XCTExpectedFailure.Options()
        options.isStrict = false
        XCTExpectFailure("a probe records, it does not judge", options: options)
        let end = Date.now.addingTimeInterval(Self.seconds)
        var launch = 0
        while Date.now < end {
            let variant = Self.variants[launch % Self.variants.count]
            hasStalled = false
            let arguments = variant == "immediately" ? ["-ngterm-probe-immediately"] : []
            let app = FakeApp.launch(withKey: true, arguments: arguments, for: self)
            log("launch \(launch) \(variant)")
            FakeApp.showMachines(in: app)
            app.buttons["settings"].tap()
            FormScroll.scroll(to: app.buttons["import-key"], in: app.collectionViews["settings-form"], swipes: 12)
            for count in 0..<Self.visits where !hasStalled && Date.now < end {
                visit(app, isControl: launch == 0 && count == 1)
                log("visit \(launch).\(count) \(variant) \(hasStalled ? "stalled" : "idle")")
            }
            if launch == 0, Self.isStressed {
                dump("stress")
            }
            app.terminate()
            launch += 1
        }
        log("end launches=\(launch) stalls=\(stalls)")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
