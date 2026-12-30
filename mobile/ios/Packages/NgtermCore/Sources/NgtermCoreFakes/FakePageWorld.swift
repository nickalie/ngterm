#if NGTERM_FAKES
    import NgtermCore

    /// What a ``FakeMobileCore`` holds of pages: those open, and what a test gives them.
    internal struct FakePageWorld {
        /// The pages open, by id.
        internal var open: [String: RemotePage] = [:]
        /// The files the pages read, by address; any other is refused.
        internal var files: [String: PageFile] = [:]
        /// What becomes of a navigation, by address; any other is allowed.
        internal var navigations: [String: PageNavigation] = [:]
        /// The answer to each request of a page, as JSON.
        internal var answer = "{}"
        /// What the core tells once a page session is opened, by session id.
        internal var sessionEvents: [String: [MobileEvent]] = [:]

        /// The page of the page session `sessionId` of `machineId`, if it is open.
        internal func session(_ machineId: String, _ sessionId: String) -> RemotePage? {
            open.values.first { $0.isSession && $0.machineId == machineId && $0.sessionId == sessionId }
        }

        /// Takes `event` into account, as a test or the fake itself tells it.
        internal mutating func note(_ event: MobileEvent) {
            switch event {
            case .pageOpened(let page, _), .pageChanged(let page):
                open[page.id] = page

            case .pageClosed(_, _, let pageId, _):
                open[pageId] = nil

            default:
                break
            }
        }

        /// The page `pageId` after its web view did what `report` says, or `nil` when that changes nothing in it.
        internal func reported(_ pageId: String, _ report: PageReport) -> RemotePage? {
            guard let before = open[pageId] else {
                return nil
            }
            var page = before
            switch report {
            case .started:
                page.load = .loading

            case .finished:
                page.load = .loaded
                page.contentShown = true

            case .failed(let reason), .interrupted(let reason):
                page.load = .failed(reason: reason)

            case .shown(_, let title, let canGoBack, let canGoForward):
                page.title = title
                page.canGoBack = canGoBack
                page.canGoForward = canGoForward

            default:
                break
            }
            return page == before ? nil : page
        }
    }
#endif
