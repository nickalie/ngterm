import NgtermCore

// What the screen shows, read from the stores as they are now.
extension SessionsModel {
    /// What the screen knows of the machine; `nil` once it is no longer saved (removed while its screen was open).
    public var state: MachineSessions? {
        guard let machine = graph.machines.machine(id: machineId) else {
            return nil
        }
        let connections = graph.connections
        let listing = connections.trees[machineId]
        let create = graph.creates.underWay
        var made = MachineSessions(
            machine: machine,
            link: connections.link(of: machineId),
            isListed: listing != nil,
            sessions: listing ?? [],
            failure: connections.treeFailures[machineId],
            attached: (connections.attached[machineId] ?? []).union(graph.pages.held(of: machineId)),
            isOffline: !graph.network.isOnline,
            isRefreshing: isRefreshing,
            ending: ending,
            peer: connections.peers[machineId],
            sessionPeers: Dictionary(
                uniqueKeysWithValues: connections.sessionPeers.compactMap { key, peer in
                    key.machineId == machineId ? (key.sessionId, peer) : nil
                }
            ),
            duplicating: create?.machineId == machineId ? create?.source : nil,
            isCreating: create != nil,
            hint: connections.hints[machineId],
            catalog: connections.catalogs[machineId],
            filter: listing.map { sessions in
                let rows = shownSessions(
                    machineId: machineId,
                    sessions: sessions.map(\.listed),
                    query: query,
                    collapsed: graph.collapsedSessions.collapsed,
                    recentSinceMs: recentSince
                )
                return SessionsFilter(query: query, rows: rows)
            }
        )
        made.recent = recent
        made.progress = Dictionary(
            uniqueKeysWithValues: graph.live.sessions.compactMap { key, live in
                key.machineId == machineId ? live.progress.map { (key.sessionId, $0) } : nil
            }
        )
        return made
    }

    private var recentSince: Int64? {
        // read, so a check makes the list anew
        _ = recentChecks
        return recent.since(graph.connections.clock())
    }
}
