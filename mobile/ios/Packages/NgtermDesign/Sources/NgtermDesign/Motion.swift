import SwiftUI

/// How long motion takes (DESIGN.md > Motion): it answers an action, and nothing moves on its own but what a program
/// or a machine asks to move (a status that blinks, a machine's cursor, the line of work with no known end).
///
/// With Reduce Motion on, every animation is a cut.
public enum Motion {
    /// A selection, a tint.
    public static let quick = 0.12
    /// A panel appearing.
    public static let standard = 0.22
    /// One way of a blink, as the desktop's status blinks.
    public static let blink = 0.5
    /// How long the cursor of a machine's look stays, and how long it is gone, as Ghostty's.
    public static let cursorBlink = 0.6
    /// One way of the line of work with no known end.
    public static let sweep = 1.2

    /// The animation for `duration`, or none with Reduce Motion on.
    public static func animation(_ duration: Double, reduceMotion: Bool) -> Animation? {
        reduceMotion ? nil : .easeOut(duration: duration)
    }
}
