import NgtermDesign
import NgtermTerminal
import SwiftUI

/// The session view (mobile/android's `SessionsDestination` for an open session): the session live, or gone once it
/// ended on its machine while open, with Close.
///
/// A page session shows its page (``PageSessionView``).
///
/// A compact width shows one pane at a time, a regular width the origin's split. Once the session is let go some other
/// way (Detach, End session, a disconnect), the view asks its window to close it. While it shows, the screen stays
/// awake when Settings asks for it, its extra keys lay out as Settings says, and the session's open asks and its
/// compose sheet show in a sheet over it (``AskPrompt``), which stays as the session goes from live to gone. A
/// Duplicate opens its copy through `actions` only while the view still shows. Its caller gives it the session's
/// identity (`.id`), so another session gets a view of its own.
public struct SessionScreen: View {
    @Environment(\.colorScheme)
    private var colorScheme
    @Environment(\.horizontalSizeClass)
    private var sizeClass

    private let graph: AppGraph
    private let key: SessionKey
    private let actions: SessionActions
    // a page session has no terminal, and none of what comes over one
    private let isPage: Bool
    @State private var model: SessionModel
    @State private var holder = UUID()

    /// The body of the view.
    public var body: some View {
        // the sheets hang on the stack, not on a state's view: that one goes as the state changes
        ZStack {
            content
        }
        .onAppear {
            model.setShowing(true)
            graph.screenAwake.hold(holder, wanted: graph.settings.settings.keepScreenOn)
        }
        .onDisappear {
            model.setShowing(false)
            graph.screenAwake.hold(holder, wanted: false)
        }
        .onChange(of: graph.settings.settings.keepScreenOn) { _, keepsOn in
            graph.screenAwake.hold(holder, wanted: keepsOn)
        }
        .onChange(of: graph.settings.settings.extraKeys, initial: true) { _, choice in
            model.keyboard.layout = ExtraKeysLayout(choice)
        }
        .sessionPrompts(graph, of: model)
    }

    @ViewBuilder private var content: some View {
        if isPage {
            PageSessionView(graph: graph, key: key, actions: actions)
        } else {
            terminals
        }
    }

    @ViewBuilder private var terminals: some View {
        switch model.state {
        case .live(let session, let focused):
            SessionLiveView(
                model: model,
                session: session,
                focused: focused,
                isCompact: sizeClass != .regular,
                look: TerminalLook(graph.settings.settings, isDark: colorScheme == .dark, host: session.live.look),
                actions: actions
            )

        case .gone(let name, let machine):
            StatePanel(
                title: String(localized: "\(name) is gone"),
                systemImage: "terminal",
                message: String(localized: "It ended on \(machine), so there is nothing left to show."),
                action: RowAction(String(localized: "Close"), perform: actions.close)
            )

        case nil:
            Color.clear
                .onAppear {
                    actions.close()
                }
        }
    }

    /// The session `session` over `graph`, asking its window for `actions`; its panes type through `keyboard` (one of
    /// its own by default).
    public init(graph: AppGraph, session: SessionKey, actions: SessionActions, keyboard: TerminalKeyboard? = nil) {
        self.graph = graph
        key = session
        self.actions = actions
        isPage = graph.pages.sessions[session] != nil
        _model = State(initialValue: SessionModel(graph: graph, key: session, keyboard: keyboard))
    }
}
