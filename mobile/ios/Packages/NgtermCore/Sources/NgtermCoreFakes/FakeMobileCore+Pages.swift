#if NGTERM_FAKES
    import NgtermCore

    // The fake core's pages. A test opens one with `emit(.pageOpened(page:setup:))` and commands its web view with
    // `emit(.pageCommand(pageId:command:))`; the fake then follows it as the real core does where the app sees it: a
    // report changes what the page shows, a hide and a close tell of themselves, a step and a reload command the web
    // view, and a page session tells what `pageSessionEvents` holds for it.
    extension FakeMobileCore {
        /// Why a page's read of a file that ``pageFiles`` doesn't hold is refused.
        public static let noSuchFile = "no such file"

        /// The pages open and not closed since, by id.
        public var openPages: [String: RemotePage] {
            state.withLock { $0.pages.open }
        }

        /// The files the pages read, by address; any other read is refused.
        public var pageFiles: [String: PageFile] {
            get { state.withLock { $0.pages.files } }
            set { state.withLock { $0.pages.files = newValue } }
        }

        /// What becomes of a page's navigation, by address; any other is allowed.
        public var pageNavigations: [String: PageNavigation] {
            get { state.withLock { $0.pages.navigations } }
            set { state.withLock { $0.pages.navigations = newValue } }
        }

        /// The answer to each request of a page, as JSON.
        public var pageAnswer: String {
            get { state.withLock { $0.pages.answer } }
            set { state.withLock { $0.pages.answer = newValue } }
        }

        /// What the core tells once a page session is opened, by session id, after its opening.
        public var pageSessionEvents: [String: [MobileEvent]] {
            get { state.withLock { $0.pages.sessionEvents } }
            set { state.withLock { $0.pages.sessionEvents = newValue } }
        }

        /// Records the call.
        public func showPages(_ shows: Bool) throws {
            try record("showPages", [shows])
        }

        /// Records the call.
        public func setPageTheme(_ theme: PageTheme) throws {
            try record("setPageTheme", [theme])
        }

        /// Tells that the page session opens, then what ``pageSessionEvents`` holds for it.
        public func openPageSession(machineId: String, sessionId: String) throws {
            try record("openPageSession", [machineId, sessionId])
            emit(.pageSession(machineId: machineId, sessionId: sessionId, state: .opening))
            for event in pageSessionEvents[sessionId] ?? [] {
                emit(event)
            }
        }

        /// Closes the page of the page session, if it is open.
        public func closePageSession(machineId: String, sessionId: String) throws {
            try record("closePageSession", [machineId, sessionId])
            if let page = state.withLock({ $0.pages.session(machineId, sessionId) }) {
                closed(page)
            }
        }

        /// Closes an open page.
        public func closePage(pageId: String) throws {
            try record("closePage", [pageId])
            if let page = openPages[pageId] {
                closed(page)
            }
        }

        /// Hides an open page or shows it again, unless it is a page session.
        public func hidePage(pageId: String, hidden: Bool) throws {
            try record("hidePage", [pageId, hidden])
            if var page = openPages[pageId], !page.isSession {
                page.hidden = hidden
                emit(.pageChanged(page: page))
            }
        }

        /// Has an open page's web view load again.
        public func reloadPage(pageId: String) throws {
            try record("reloadPage", [pageId])
            if openPages[pageId] != nil {
                emit(.pageCommand(pageId: pageId, command: .reload))
            }
        }

        /// Has an open page's web view go a step, where it can.
        public func navigatePage(pageId: String, forward: Bool) throws {
            try record("navigatePage", [pageId, forward])
            if let page = openPages[pageId], forward ? page.canGoForward : page.canGoBack {
                emit(.pageCommand(pageId: pageId, command: forward ? .forward : .back))
            }
        }

        /// Records the call.
        public func searchPage(pageId: String) throws {
            try record("searchPage", [pageId])
        }

        /// Records the call, and tells of the page when it changes what the page shows.
        public func pageReport(pageId: String, report: PageReport) throws {
            try record("pageReport", [pageId, report])
            if let page = state.withLock({ $0.pages.reported(pageId, report) }) {
                emit(.pageChanged(page: page))
            }
        }

        /// The file of ``pageFiles`` at `address`; ``PageError/Refused(reason:)`` for any other.
        nonisolated(nonsending) public func pageResource(pageId: String, address: String) async throws -> PageFile {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("pageResource", [pageId, address])
                try await call.pass()
                guard let file = pageFiles[address] else {
                    throw PageError.Refused(reason: Self.noSuchFile)
                }
                return file
            }
        }

        /// ``pageAnswer``.
        nonisolated(nonsending) public func pageRequest(pageId: String, body: String) async throws -> String {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("pageRequest", [pageId, body])
                try await call.pass()
                return pageAnswer
            }
        }

        /// What ``pageNavigations`` holds for `address`, else it is allowed.
        nonisolated(nonsending) public func pageNavigation(
            pageId: String,
            address: String,
            target: PageTarget,
            clicked: Bool
        ) async -> PageNavigation {
            let call = recordHeld("pageNavigation", [pageId, address, target, clicked])
            await call.hold?.wait()
            return pageNavigations[address] ?? .allow
        }

        /// Closes each open page that `isGoing` picks, as the app leaves what it covers.
        internal func closePages(where isGoing: (RemotePage) -> Bool) {
            for page in openPages.values.filter(isGoing).sorted(by: { $0.id < $1.id }) {
                closed(page)
            }
        }

        private func closed(_ page: RemotePage) {
            emit(
                .pageClosed(
                    machineId: page.machineId,
                    sessionId: page.sessionId,
                    pageId: page.id,
                    end: .closed
                )
            )
        }
    }
#endif
