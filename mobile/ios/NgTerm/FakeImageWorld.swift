#if DEBUG
    import Foundation
    import NgtermCore
    import NgtermCoreFakes

    /// The fake session's first pane with an image of a program in it, for the UI test that reads its pixels
    /// (``FakeSessionWorld``).
    ///
    /// The image is red all over. It covers the whole width of the pane's grid from row ``firstRow`` to the last one,
    /// in the layer below the text, and the rest of the pane shows the terminal's ground.
    internal enum FakeImageWorld {
        /// The first row that the image covers.
        internal static let firstRow = 2
        private static let columns = 40
        private static let rows = 12
        private static let cell: FakePlacement.Pixels = (10, 20)
        // the image, of one pixel, and that pixel
        private static let image = FakeImage(id: 1, width: 1, height: 1)
        private static let red = PaneImage(width: 1, height: 1, pixels: Data([.max, 0, 0, .max]))

        private static func frames(since: UInt64) -> Data {
            let size = (width: UInt32(columns) * cell.width, height: UInt32(rows - firstRow) * cell.height)
            return RowBufferWriter(columns: columns, rows: rows, seq: since + 1)
                .text(0, "P1 ready")
                .images(
                    cell: cell,
                    held: [image],
                    placements: [FakePlacement(image, layer: 1, cell: (0, Int32(firstRow)), size: size)]
                )
                .bytes()
        }

        /// Has the first pane of the session of `core` show the image.
        internal static func seed(_ core: FakeMobileCore) {
            let others = core.paneFactory
            core.paneFactory = { machine, session, paneId, size in
                guard session == FakeSessionWorld.sessionId, paneId == "P1" else {
                    return others(machine, session, paneId, size)
                }
                let pane = FakePane(paneId: paneId, frames: frames)
                pane.images = { key in key == image.key ? red : nil }
                return pane
            }
        }
    }
#endif
