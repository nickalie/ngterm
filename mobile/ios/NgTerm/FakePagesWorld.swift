#if DEBUG
    import Foundation
    import NgtermCore
    import NgtermCoreFakes

    /// The fake world's pages on `split` (``FakeSessionWorld``), for the pages' UI tests.
    ///
    /// The origin opens `guide.html` over `work` as it is attached: two steps, with a link from the first to the
    /// second. `split` also lists the page session `docs`. Each page is drawn by the app's own web view, which reads
    /// these files through the fake core.
    ///
    /// On ``FakeCues/Cue/pageTaken`` the origin takes `guide.html` back. On ``FakeCues/Cue/pageLost`` the connection of
    /// `docs` goes, and on ``FakeCues/Cue/pageBack`` it is live again.
    internal enum FakePagesWorld {
        /// The page session's id and name.
        internal static let docsId = "docs"
        private static let guideId = "guide"
        private static let guideName = "guide.html"
        private static let machineId = FakeSessionWorld.machineId
        private static let sessionId = FakeSessionWorld.sessionId

        private static var guide: RemotePage {
            var page = fakePage(id: guideId, machineId: machineId, sessionId: sessionId, name: guideName)
            page.navigation = true
            return page
        }

        private static var docs: RemotePage {
            fakePage(id: docsId, machineId: machineId, sessionId: docsId, isSession: true, name: docsId)
        }

        private static func address(_ page: String, _ file: String) -> String {
            "ngterm-page://\(page)/\(file)"
        }

        private static func html(title: String, _ body: String) -> PageFile {
            let source = """
                <!doctype html><meta name="viewport" content="width=device-width"><title>\(title)</title>
                <style>
                body { font: -apple-system-body; background: #1b2226; color: #e3e8ea }
                a { color: #8dbce0 }
                </style>
                \(body)
                """
            return PageFile(mimeType: "text/html", bytes: Data(source.utf8))
        }

        private static func arrival(of page: RemotePage) -> [MobileEvent] {
            [
                .pageOpened(page: page, setup: fakePageSetup()),
                .pageCommand(pageId: page.id, command: .load(address: address(page.id, "index.html"))),
            ]
        }

        private static func session(_ state: PageSessionState) -> MobileEvent {
            .pageSession(machineId: machineId, sessionId: docsId, state: state)
        }

        /// Gives `core`, which has the fake session, its pages; each later step waits for its `cue`.
        @MainActor
        internal static func seed(_ core: FakeMobileCore, cue: @escaping @Sendable (FakeCues.Cue) async -> Void) {
            core.sessions[machineId, default: []].append(fakeSession(id: docsId, name: docsId, page: "file"))
            core.pageFiles = [
                address(guideId, "index.html"): html(
                    title: "First step",
                    "<h1>Split a session</h1><p><a href='second.html'>Go to the second step</a></p>"
                ),
                address(guideId, "second.html"): html(title: "Second step", "<h1>Close the split</h1>"),
                address(docsId, "index.html"): html(title: "The docs", "<h1>All the docs</h1>"),
            ]
            core.attachEvents[sessionId, default: []] += arrival(of: guide)
            core.pageSessionEvents[docsId] = arrival(of: docs) + [session(.live)]
            Task {
                await cue(.pageTaken)
                core.emit(.pageClosed(machineId: machineId, sessionId: sessionId, pageId: guideId, end: .takenBack))
            }
            Task {
                await cue(.pageLost)
                core.emit(session(.reconnecting))
                await cue(.pageBack)
                core.emit(session(.live))
            }
        }
    }
#endif
