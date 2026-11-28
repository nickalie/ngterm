#if NGTERM_FAKES
    import NgtermCore

    /// A session as a machine's tree lists it.
    ///
    /// What a test doesn't care about is left plain. `peer` is the app its machine runs (`nil`: the listing doesn't
    /// say, which reads as ngterm). A headless machine's catalog marks a session that `ended` and a page row with its
    /// `page` kind (`file` or `url`).
    public func fakeSession(
        id: String,
        name: String? = nil,
        parent: String? = nil,
        paneCount: UInt32 = 1,
        peer: PeerKind? = nil,
        ended: Bool = false,
        page: String? = nil,
        scratch: String? = nil
    ) -> RemoteSession {
        RemoteSession(
            id: id,
            name: name ?? id,
            windowName: "main",
            workspaceName: "default",
            context: nil,
            cwd: "/home/fake",
            status: nil,
            statusColor: nil,
            statusShape: nil,
            parent: parent,
            paneCount: paneCount,
            splitAxis: nil,
            peer: peer,
            ended: ended,
            page: page,
            scratch: scratch
        )
    }
#endif
