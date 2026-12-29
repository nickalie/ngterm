import SwiftUI

/// A status's glyph alone, in `color`, sized with the text around it.
///
/// Decorative: the word next to it is what VoiceOver reads. A glyph that `blinks` fades out and in (``Blinking``).
public struct StatusGlyph: View {
    private let shape: StatusShape
    private let color: Color
    private let blinks: Bool

    /// The body of the view.
    public var body: some View {
        Image(systemName: shape.symbolName)
            .font(Typography.statusWord)
            .fontWeight(shape.isStroke ? .heavy : nil)
            .imageScale(.small)
            .rowForeground(color)
            .modifier(Blinking(isOn: blinks))
            .accessibilityHidden(true)
    }

    /// The glyph of `shape` in `color`, blinking or not.
    public init(_ shape: StatusShape, color: Color, blinks: Bool = false) {
        self.shape = shape
        self.color = color
        self.blinks = blinks
    }
}
