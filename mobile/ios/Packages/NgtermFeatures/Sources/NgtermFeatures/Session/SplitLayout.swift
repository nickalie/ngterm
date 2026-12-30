import NgtermCore
import NgtermDesign
import SwiftUI

/// A session's split as its origin lays it out (mobile/android's `SplitLayout`).
///
/// Two panes side by side (`vertical`, the divider's direction) or stacked (`horizontal`), split by a hairline, each
/// with a gutter at its leading edge where the selected one shows the focus bar. One pane, a split the origin hides
/// (`shown` false), or one this device's pane tabs set aside (`isSplit` false), shows the selected pane alone. A gutter
/// stands on the ground of its pane's terminal, which the machine may choose, so the bar is moved until it shows there.
internal struct SplitLayout<Pane: View>: View {
    @Environment(\.colorScheme)
    private var colorScheme
    @Environment(\.colorSchemeContrast)
    private var contrast

    internal let spots: [PaneSpot]
    internal let layout: RemoteLayout
    internal let focused: String?
    internal let look: TerminalLook
    internal var isSplit = true
    @ViewBuilder internal let pane: (PaneSpot) -> Pane

    internal var body: some View {
        if isSplit, spots.count == SplitMetrics.panes, layout.shown, let axis = layout.axis {
            if axis == SplitMetrics.sideBySide {
                HStack(spacing: 0) {
                    half(spots[0])
                    Divider()
                    half(spots[1])
                }
            } else {
                VStack(spacing: 0) {
                    half(spots[0])
                    Divider()
                    half(spots[1])
                }
            }
        } else if let alone = spots.first(where: { $0.id == focused }) ?? spots.first {
            // a gutter as a split's, so the text keeps off the screen's edge
            pane(alone)
                .padding(.horizontal, Spacing.xSmall)
                .background(look.ground(of: alone), ignoresSafeAreaEdges: [])
        }
    }

    // a pane of a shown split: the gutter with the focus bar when it has the focus, then the pane
    private func half(_ spot: PaneSpot) -> some View {
        HStack(spacing: 0) {
            Capsule()
                .fill(spot.id == focused ? bar(of: spot).color : .clear)
                .frame(width: SplitMetrics.barWidth, height: SplitMetrics.barLength)
                .frame(width: Spacing.xSmall)
                .accessibilityHidden(true)
            pane(spot)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(look.ground(of: spot), ignoresSafeAreaEdges: [])
    }

    private func bar(of spot: PaneSpot) -> RGB {
        let tint = Palette.tint.resolved(in: Appearance(colorScheme: colorScheme, contrast: contrast))
        // the app's own ground, where the tint shows as it is
        guard !spot.isChatView else {
            return tint
        }
        return tint.readable(on: [look.palette.background], minimum: Contrast.graphic)
    }
}
