import Testing
import UIKit

@testable import NgTerm

/// The view animations held off for the UI tests: XCTest counts each one that starts.
@MainActor
@Suite("still views")
internal struct StillViewsTests {
    // moves a view as UIKit moves an iPad's sheet with the keyboard (animations turned on first), and tells whether
    // the move animates
    private static func animatesAMove() -> Bool {
        let view = UIView()
        let wasEnabled = UIView.areAnimationsEnabled
        UIView.setAnimationsEnabled(true)
        UIView.animate(withDuration: 1) {
            view.center.y = 1
        }
        UIView.setAnimationsEnabled(wasEnabled)
        return view.layer.animationKeys()?.isEmpty == false
    }

    @Test("a move that turns the view animations on for itself does not animate while they are held")
    internal func heldOff() {
        let release = StillViews.hold()
        let animates = Self.animatesAMove()
        release()
        #expect(!animates)
    }

    @Test("once let go, the view animations are as they were")
    internal func letGo() {
        let wasEnabled = UIView.areAnimationsEnabled
        StillViews.hold()()
        #expect(UIView.areAnimationsEnabled == wasEnabled)
        #expect(Self.animatesAMove())
    }
}
