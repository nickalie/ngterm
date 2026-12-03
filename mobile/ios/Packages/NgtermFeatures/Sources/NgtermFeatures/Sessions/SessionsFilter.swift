import NgtermCore

/// What the search and the collapsed sessions leave of a machine's list: what the search field holds (`query`) and
/// the rows they keep, in the listing's order (`rows`).
public struct SessionsFilter: Hashable, Sendable {
    /// What the search field holds.
    public let query: String
    /// The rows the list shows, each with its companions' count and state.
    public let rows: [ShownSession]

    /// The `rows` left for `query`.
    public init(query: String, rows: [ShownSession]) {
        self.query = query
        self.rows = rows
    }
}
