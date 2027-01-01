import SwiftUI

/// A program's progress as a line: as far as its percentage, or moving when it doesn't say how far it is; in `failed`
/// once it stopped with an error, in `secondaryText` while it is paused.
///
/// VoiceOver reads it in words.
public struct ProgressLine: View {
    private static let height: Double = 3
    private static let whole = 100
    // how much of the track the moving part takes
    private static let part = 0.3
    // where the moving part stands with no motion: in the middle, so it doesn't read as an amount
    private static let middle = 0.5

    @Environment(\.accessibilityReduceMotion)
    private var reduceMotion
    @Environment(\.standsStill)
    private var standsStill

    private let progress: WorkProgress

    /// The body of the view.
    public var body: some View {
        GeometryReader { track in
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(Color(uiColor: .tertiarySystemFill))
                if progress.state == .working, progress.percent == nil {
                    sweep(over: track.size.width)
                } else {
                    // a program that failed or paused with no number still shows its color
                    Capsule()
                        .fill(color)
                        .frame(width: track.size.width * Double(progress.percent ?? Self.whole) / Double(Self.whole))
                }
            }
        }
        .frame(height: Self.height)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(words)
    }

    private var color: Color {
        switch progress.state {
        case .failed:
            Palette.failed.color

        case .paused:
            Palette.secondaryText.color

        case .working:
            Palette.tint.color
        }
    }

    private var words: String {
        switch progress.state {
        case .failed:
            String(localized: "Stopped with an error", bundle: .module)

        case .paused:
            String(localized: "Paused", bundle: .module)

        case .working:
            progress.percent.map { String(localized: "\($0) percent done", bundle: .module) }
                ?? String(localized: "Working", bundle: .module)
        }
    }

    /// The line of `progress`.
    public init(_ progress: WorkProgress) {
        self.progress = progress
    }

    @ViewBuilder
    private func sweep(over width: Double) -> some View {
        let runner = Capsule()
            .fill(color)
            .frame(width: width * Self.part)
        let room = width * (1 - Self.part)
        if reduceMotion || standsStill {
            runner.offset(x: room * Self.middle)
        } else {
            runner.phaseAnimator([0, room]) { moving, place in
                moving.offset(x: place)
            } animation: { _ in
                .easeInOut(duration: Motion.sweep)
            }
        }
    }
}
