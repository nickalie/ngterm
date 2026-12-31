import Foundation

/// The placements that each row of a screen shows, bottom to top: a row draws its own, and a change of the images draws
/// only the rows that it changed.
internal struct ImageRows: Sendable {
    // How many times over a row's cells are drawn at most, the placements on top first: a program can put thousands of
    // images on one cell, and each costs the main thread.
    private static let mostCovers = 16

    /// The size of a cell in the pixels that the placements are in.
    internal let cell: PixelPair
    private let rows: [[ImagePlacement]]

    /// The placements of `images` on a grid of `columns` × `count` cells.
    internal init(_ images: ScreenImages, columns: Int, count: Int) {
        cell = images.cell
        guard !images.placements.isEmpty else {
            rows = []
            return
        }
        var room = Array(repeating: Double(max(columns, 1) * Self.mostCovers), count: count)
        var found: [[ImagePlacement]] = Array(repeating: [], count: count)
        for placement in images.placements.reversed() {
            let area = ImageArea(of: placement, cell: cell)
            let first = Int(min(max(area.top.rounded(.down), 0), Double(count)))
            let end = Int(min(max(area.bottom.rounded(.up), 0), Double(count)))
            let covers = max(min(area.right, Double(columns)) - max(area.left, 0), 1)
            guard first < end, area.right > 0 else {
                continue
            }
            for index in first..<end where room[index] > 0 {
                room[index] -= covers
                found[index].append(placement)
            }
        }
        rows = found.map { $0.reversed() }
    }

    /// The rows that show other images than they do in `other`, or show them elsewhere.
    internal func changes(from other: Self) -> IndexSet {
        IndexSet(
            (0..<max(rows.count, other.rows.count)).filter { index in
                let now = placements(on: index)
                return now != other.placements(on: index) || cell != other.cell && !now.isEmpty
            }
        )
    }

    /// The rows that show an image of `keys`.
    internal func showing(_ keys: Set<ImageKey>) -> IndexSet {
        IndexSet(rows.indices.filter { index in rows[index].contains { keys.contains($0.image.key) } })
    }

    /// The placements on row `index`.
    internal func placements(on index: Int) -> [ImagePlacement] {
        rows.indices.contains(index) ? rows[index] : []
    }
}
