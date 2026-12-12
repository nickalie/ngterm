import XCTest

/// Scrolls of a form (Settings' list) that bring a row wholly into view before a press or tap, and its switches' flips.
internal enum FormScroll {
    // a drag's reach, as a share of the form's height; its distance from the leading edge; its press and hold
    private static let dragReach: CGFloat = 0.35
    private static let dragEdge: CGFloat = 0.08
    private static let dragPress: TimeInterval = 0.05
    private static let dragHold: TimeInterval = 0.3
    private static let half: CGFloat = 0.5
    // a switch's press, how many presses a flip may take, and how long each one's result is watched for
    private static let switchPress: TimeInterval = 0.6
    private static let switchPresses = 3
    private static let switchRead: TimeInterval = 3

    /// Scrolls `form` until all of `element` is in it: swipes up until the list holds it, then drags it to the middle.
    ///
    /// Hittable is not enough: a row with only a sliver above the foot of an iPad's sheet is hittable, and a press at
    /// its hit point lands outside the sheet and closes it. A swipe's momentum carries a row past the whole view, so
    /// the last moves are drags that end held. A row that a read found and a later read did not went on up with the
    /// momentum of the swipe before it, so the form drags back down. Each move comes from a read that completed: a read
    /// that failed is done again and uses none of the `swipes`.
    @MainActor
    internal static func scroll(to element: XCUIElement, in form: XCUIElement, swipes: Int) {
        var held = false
        for _ in 0..<swipes {
            if isWhollyShown(element, in: form) {
                break
            }
            let answer = ScreenRead.now { ScreenRead.isShown(element) }
            switch answer {
            case .failed:
                XCTFail("no read of \(element) completed")
                return

            case .doesNotHold where held:
                drag(form, by: form.frame.height)

            case .doesNotHold:
                form.swipeUp()

            case .holds:
                held = true
                drag(form, by: form.frame.midY - element.frame.midY)
            }
        }
        XCTAssertTrue(isWhollyShown(element, in: form), "\(element) never came wholly into view")
    }

    // drags at the form's leading edge, clear of its switches, and holds at the end so the list stops there
    @MainActor
    internal static func drag(_ form: XCUIElement, by distance: CGFloat) {
        let reach = max(-dragReach, min(dragReach, distance / form.frame.height))
        let start = form.coordinate(withNormalizedOffset: CGVector(dx: dragEdge, dy: half - reach * half))
        let end = form.coordinate(withNormalizedOffset: CGVector(dx: dragEdge, dy: half + reach * half))
        start.press(forDuration: dragPress, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: dragHold)
    }

    @MainActor
    private static func isWhollyShown(_ element: XCUIElement, in form: XCUIElement) -> Bool {
        element.exists && element.isHittable && form.frame.contains(element.frame)
    }

    /// Touches the switch inside `row` until the row reads `value`, leaving the caller to assert that it does.
    ///
    /// The touch lands on the switch itself, at the row's trailing end. UISwitch starts its press on a 10 ms timer, and
    /// a tap lasts 67 ms: when XCTest's own accessibility snapshots hold the app's main thread for longer, as on a
    /// loaded host, the touch's down and up are handled together, the timer never runs and the switch ignores the
    /// touch. A 0.6 s press outlasts most of those stalls; one that doesn't is repeated. A dead switch still fails the
    /// assert.
    @MainActor
    internal static func flip(_ row: XCUIElement, to value: String) {
        let flipped = NSPredicate(format: "value == %@", value)
        for _ in 0..<switchPresses {
            row.switches.firstMatch.press(forDuration: switchPress)
            let read = ScreenRead.step(lasting: switchRead).poll { ScreenRead.shows(row, matching: flipped) }
            if read.held {
                return
            }
        }
    }
}
