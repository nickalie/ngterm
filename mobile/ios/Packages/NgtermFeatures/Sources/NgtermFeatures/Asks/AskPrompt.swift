import NgtermDesign
import SwiftUI

/// The first open ask of the session a view shows, in a sheet over it (mobile/android's `AskPrompt`; the ask rule: an
/// ask out of sight is a notification instead), and once none is open, its first open pick (mobile/android's
/// `PickPrompt`; a pick out of sight waits), and with neither, the compose sheet of the view's `model`: an ask takes
/// its place while it is open, and the draft comes back after it.
///
/// A swipe closes the compose sheet and keeps its draft.
///
/// A sheet opens only while the session is on screen (``AskPresence``): a prompt that came meanwhile opens as the user
/// comes back to the session, or to the app.
///
/// The view tells ``Asks`` whether its session is on screen: shown, and its window not in the background. The answer,
/// or a swipe that dismisses the sheet (which the origin gets as Escape, or a pick as a cancel), goes to the core
/// once; a sheet whose ask or pick went (answered elsewhere, dismissed, taken back) goes by itself, and so does one
/// whose view goes (another session opened in its place, its window closed, a step back to the lists), leaving its ask,
/// pick or compose sheet open for the view's return. An ask's draft is ``Asks``', kept with the open ask rather than
/// with this view, so one that left the screen comes back as the user left it.
internal struct AskPrompt: ViewModifier {
    @Environment(\.scenePhase)
    private var phase

    internal let graph: AppGraph
    internal let key: SessionKey
    internal let model: SessionModel?
    @State private var shown: SessionPrompt?
    @State private var presence = AskPresence()

    private var first: SessionPrompt? {
        if let ask = graph.asks.open.first(where: { $0.key == key }) {
            return .ask(ask)
        }
        if let pick = graph.picks.open.first(where: { $0.key == key }) {
            return .pick(pick)
        }
        return model?.composer.map(SessionPrompt.compose)
    }

    // a sheet the user swiped away escapes its ask, cancels its pick or closes its draft; one closed because its prompt
    // or its view went is left be
    private var presented: Binding<SessionPrompt?> {
        Binding {
            shown
        } set: { open in
            if open == nil, let gone = shown {
                escapeIfSwiped(gone)
            }
            shown = open
        }
    }

    internal func body(content: Content) -> some View {
        content
            .onAppear {
                presence.isVisible = true
                report()
            }
            .onDisappear {
                presence.isVisible = false
                report()
            }
            .onChange(of: phase) {
                report()
            }
            .onChange(of: first, initial: true) {
                settle()
            }
            .sheet(item: presented) { prompt in
                question(prompt)
                    .ngtermTheme()
            }
    }

    private func report() {
        presence.isInBackground = phase == .background
        graph.asks.showing(key, isShown: presence.isShown)
        settle()
    }

    private func settle() {
        shown = presence.prompt(first: first, shown: shown)
    }

    // A sheet also goes as the view it hangs on goes, which SwiftUI may tell through the same binding, and before the
    // view's own disappearance: decided a moment later, only a sheet gone while its view still shows was swiped away.
    private func escapeIfSwiped(_ gone: SessionPrompt) {
        let view = presence
        let asks = graph.asks
        let picks = graph.picks
        let composing = model
        Task { @MainActor in
            guard view.isShown else {
                return
            }
            switch gone {
            case .ask(let open):
                if asks.find(open.key, askId: open.ask.id) != nil {
                    asks.answer(open.key, askId: open.ask.id, reply: AskDraft.escaped)
                }

            case .compose(let composer):
                if composing?.composer == composer {
                    composing?.closeCompose()
                }

            case .pick(let open):
                if picks.find(open.key, pickId: open.pick.id) != nil {
                    picks.answer(open.key, pickId: open.pick.id, reply: .cancelled)
                }
            }
        }
    }

    @ViewBuilder
    private func question(_ prompt: SessionPrompt) -> some View {
        switch prompt {
        case .ask(let open):
            AskQuestion(ask: open.ask, draft: draft(of: open)) { reply in
                graph.asks.answer(open.key, askId: open.ask.id, reply: reply)
            }

        case .compose(let composer):
            if let model {
                ComposeSheet(
                    composer: composer,
                    session: model.name,
                    block: model.composeBlock,
                    actions: ComposeSheet.Actions(
                        insert: { model.insertDraft(allowUnsafe: $0) },
                        cancel: model.cancelCompose
                    )
                )
            }

        case .pick(let open):
            PickQuestion(pick: open.pick) { reply in
                graph.picks.answer(open.key, pickId: open.pick.id, reply: reply)
            }
        }
    }

    private func draft(of open: OpenAsk) -> Binding<AskDraft> {
        let asks = graph.asks
        return Binding {
            asks.draft(of: open)
        } set: { draft in
            asks.keep(draft, of: open)
        }
    }
}

extension View {
    /// Shows the open asks of the session `key` of `graph` in a sheet over this view, while it shows, then its open
    /// picks.
    public func askPrompt(_ graph: AppGraph, session key: SessionKey) -> some View {
        modifier(AskPrompt(graph: graph, key: key, model: nil))
    }

    /// ``askPrompt(_:session:)`` for the session of `model`, then its compose sheet.
    internal func sessionPrompts(_ graph: AppGraph, of model: SessionModel) -> some View {
        modifier(AskPrompt(graph: graph, key: model.key, model: model))
    }
}
