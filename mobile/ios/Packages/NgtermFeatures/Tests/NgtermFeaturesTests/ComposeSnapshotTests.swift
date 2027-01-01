import NgtermDesign
import SwiftUI
import Testing

@testable import NgtermFeatures

/// Goldens of the compose sheet: text ready to go, and why it can't go now.
@MainActor
@Suite("compose sheet snapshots")
internal struct ComposeSnapshotTests {
    private static func sheet(_ block: ComposeBlock?) -> some View {
        let composer = Composer(pane: SessionWorld.pane("P1"), drafts: ComposeDrafts())
        composer.write("git log --oneline \\\n  --since='2 weeks ago' \\\n  -- crates/ngterm-mobile")
        let actions = ComposeSheet.Actions(insert: ScreenSnapshot.ignoreChoice, cancel: ScreenSnapshot.ignore)
        return ComposeSheet(composer: composer, session: "docs-site", block: block, actions: actions)
            .environment(\.standsStill, true)
    }

    @Test("text for a terminal", arguments: ScreenVariant.allCases)
    internal func ready(variant: ScreenVariant) {
        ScreenSnapshot.check(Self.sheet(nil), named: "compose", variant: variant)
    }

    @Test("a pane that takes no typing now", arguments: ScreenVariant.allCases)
    internal func paused(variant: ScreenVariant) {
        ScreenSnapshot.check(Self.sheet(.paused), named: "compose-paused", variant: variant)
    }

    @Test("text written for another pane")
    internal func otherPane() {
        ScreenSnapshot.check(Self.sheet(.otherPane), named: "compose-other-pane", variant: .light)
    }
}
