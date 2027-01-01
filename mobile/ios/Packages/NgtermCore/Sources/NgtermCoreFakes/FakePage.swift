#if NGTERM_FAKES
    import NgtermCore

    /// A page as a machine opens it over the session `sessionId` of `machineId`, over its pane `paneId`, or as the page
    /// session itself (`isSession`).
    ///
    /// What a test doesn't care about is left plain: it is still to load, on a dark ground, and shows no navigation.
    public func fakePage(
        id: String = "page-1",
        machineId: String = "m1",
        sessionId: String = "s1",
        paneId: String? = nil,
        isSession: Bool = false,
        name: String = "guide.html",
        load: PageLoad? = nil
    ) -> RemotePage {
        RemotePage(
            id: id,
            machineId: machineId,
            sessionId: sessionId,
            paneId: paneId,
            isSession: isSession,
            name: name,
            title: nil,
            navigation: false,
            canGoBack: false,
            canGoForward: false,
            load: load ?? .loading,
            contentShown: load == .loaded,
            hidden: false,
            wantsFiles: false,
            searchable: false,
            background: "#1b2226"
        )
    }

    /// What a page's web view is made with: the page's own scheme alone, with its JavaScript off unless `javascript`.
    public func fakePageSetup(
        javascript: Bool = false,
        handlers: [PageHandler] = [],
        scripts: [PageScript] = [],
        contentRules: String? = nil,
        cookie: PageCookie? = nil,
        text: PageText? = nil
    ) -> PageSetup {
        PageSetup(
            javascript: javascript,
            scheme: "ngterm-page",
            text: text,
            handlers: handlers,
            scripts: scripts,
            rendererWorld: "ngterm-renderer",
            contentRules: contentRules,
            cookie: cookie
        )
    }
#endif
