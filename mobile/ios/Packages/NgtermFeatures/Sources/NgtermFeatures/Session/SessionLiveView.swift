import NgtermDesign
import NgtermTerminal
import SwiftUI

/// An attached session, live (mobile/android's `SessionScreen`): its toolbar (name, state and context, the pane
/// switcher, More: Compose text, Detach, Duplicate session, Open in New Window, End session), the origin's HUD, a strip
/// for each hidden page, and its panes, under the page that covers the whole session while one does.
///
/// Its Duplicate opens the copy in control through ``SessionActions/open``: in its place in the main window, in a
/// window of its own from a session's window.
/// A compact width shows the selected pane alone and a swipe across it moves to the next or previous one; a regular
/// width shows the origin's split, or the selected pane alone once a pane tab asked for it (``PaneAlone``). One
/// keyboard serves every pane, and its chords move between the panes and the sessions. The selected pane is the only
/// one anything typed reaches: a tab, a swipe, a chord and a touch on a pane select it, and the keyboard's focus
/// follows the selection (``TerminalKeyboard/handOver()``). The panes take the look of the session's machine when it
/// sends one; everything around them keeps the app's.
internal struct SessionLiveView: View {
    // whether the pane moves and the session moves have somewhere to go (each goes both ways or neither)
    private struct Moves: Equatable {
        let pane: Bool
        let session: Bool
    }

    // the least height the HUD shows in: below it, it would take the terminal's last rows (a phone on its side with
    // the soft keyboard up)
    private static let hudRoom: CGFloat = 320

    internal let model: SessionModel
    internal let session: AttachedSession
    internal let focused: String?
    internal let isCompact: Bool
    internal let look: TerminalLook
    internal let actions: SessionActions
    @State private var isConfirmingEnd = false
    @State private var isForward = true
    // the layout the panes show in: it follows `isCompact` a moment later, once the keyboard's focus is handed over
    @State private var shownCompact: Bool

    internal var body: some View {
        GeometryReader { geometry in
            VStack(spacing: 0) {
                if let hud = session.live.hud, geometry.size.height >= Self.hudRoom {
                    HudBanner(hud: hud)
                        .padding(.horizontal, Spacing.small)
                        .padding(.vertical, Spacing.xSmall)
                }
                if geometry.size.height >= Self.hudRoom {
                    ForEach(pages.hidden(of: model.key)) { hidden in
                        HiddenPageStrip(page: hidden.page) {
                            pages.hide(hidden, false)
                        }
                        .padding(.horizontal, Spacing.small)
                        .padding(.vertical, Spacing.xSmall)
                    }
                }
                let cover = pages.page(over: model.key)
                SessionPanesView(
                    session: session,
                    focused: focused,
                    isCompact: shownCompact,
                    actions: slotActions,
                    isForward: isForward,
                    isAlone: isSplittable && model.isAlone,
                    isCovered: cover != nil
                )
                // without a container of its own, `false` here shows VoiceOver what the panes hide (the focus bar)
                .accessibilityElement(children: .contain)
                .accessibilityHidden(cover != nil)
                .overlay {
                    if let cover {
                        PageCover(shown: cover, pages: pages)
                            .id(cover.id)
                    }
                }
            }
        }
        .background(look.surround)
        .navigationTitle(session.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            toolbar
        }
        .safeAreaInset(edge: .bottom) {
            notice
        }
        .confirmingDestructive(
            String(localized: "End \(session.name)?"),
            isPresented: $isConfirmingEnd,
            message: String(
                localized: "It stops on \(session.machine), with everything running in it. This can't be undone."
            ),
            action: RowAction(String(localized: "End session"), perform: end)
        )
        .onAppear(perform: installMoves)
        .onChange(of: moves) {
            installMoves()
        }
        .onDisappear {
            // the moves hold this view, and through it the model that holds the keyboard
            model.keyboard.shortcuts = TerminalShortcuts()
        }
        .onChange(of: isCompact) { _, compact in
            // the other layout builds the selected pane's terminal anew: the old one, still the keyboard's, hands its
            // focus (and the soft keyboard) over to it before it goes
            model.keyboard.handOver()
            shownCompact = compact
        }
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItem(placement: .principal) {
            SessionTitle(session: session, isDuplicating: model.isDuplicating)
        }
        let panes = session.live.layout?.panes ?? []
        if panes.count > 1 {
            ToolbarItem(placement: .topBarTrailing) {
                PaneSwitcher(
                    panes: panes,
                    selected: focused,
                    titles: session.live.panes.compactMapValues(\.title),
                    onSelect: tapTab,
                    split: isSplittable ? (model.isAlone ? .alone : .both) : .fixed
                )
            }
        }
        if let focused, let view = model.view(of: focused) {
            ToolbarItem(placement: .topBarTrailing) {
                ViewSwitch(view: view) { other in
                    if other == .terminal {
                        model.showTerminal(of: focused)
                    } else {
                        model.pick(focused, other)
                    }
                }
            }
        }
        ToolbarItem(placement: .topBarTrailing) {
            SessionMenu(
                name: session.name,
                items: model.menu(hasWindows: actions.openInNewWindow != nil),
                onCompose: model.compose,
                onDetach: model.detach,
                canDuplicate: model.canDuplicate,
                onDuplicate: duplicate,
                onNewWindow: actions.openInNewWindow,
                chatView: model.chatView
            ) {
                isConfirmingEnd = true
            }
        }
    }

    @ViewBuilder private var notice: some View {
        if let words = model.notice {
            Banner(.failed, message: words) {
                model.dismissNotice()
            }
            .padding(.horizontal, Spacing.large)
            .padding(.vertical, Spacing.small)
        }
    }

    private var slotActions: PaneSlot.Actions {
        PaneSlot.Actions(
            model: model,
            keyboard: model.keyboard,
            machine: session.machine,
            look: look,
            select: select,
            swipe: move(forward:),
            link: openLinked,
            session: session.name
        )
    }

    private var pages: Pages {
        model.graph.pages
    }

    // which moves go somewhere: a move with nowhere to go leaves its chord to the program
    private var moves: Moves {
        Moves(
            pane: model.neighbor(forward: true) != nil,
            session: model.neighborSession(forward: true) != nil
        )
    }

    // whether the window can show the origin's split, as the panes lay out now
    private var isSplittable: Bool {
        PaneAlone.isSplittable(session.live.layout, isCompact: shownCompact)
    }

    /// The live `session` of `model`, its pane `focused` selected, in a compact width's layout when `isCompact`, its
    /// terminals in `look`, asking its window for `actions`.
    internal init(
        model: SessionModel,
        session: AttachedSession,
        focused: String?,
        isCompact: Bool,
        look: TerminalLook,
        actions: SessionActions
    ) {
        self.model = model
        self.session = session
        self.focused = focused
        self.isCompact = isCompact
        self.look = look
        self.actions = actions
        _shownCompact = State(initialValue: isCompact)
    }

    // a pane tab's tap: it selects the pane, and toggles the split where it can show; either way the selected pane's
    // terminal may be built anew, so the keyboard's focus is handed over to it
    private func tapTab(_ paneId: String) {
        let panes = session.live.layout?.panes ?? []
        let from = model.focusedPane.flatMap(panes.firstIndex(of:)) ?? 0
        isForward = (panes.firstIndex(of: paneId) ?? 0) >= from
        if model.tapTab(paneId, isSplittable: isSplittable) {
            model.keyboard.handOver()
        }
    }

    // selects `paneId`, the keyboard's focus following; a compact width slides it in from the side it lies on
    private func select(_ paneId: String) {
        let panes = session.live.layout?.panes ?? []
        let from = model.focusedPane.flatMap(panes.firstIndex(of:)) ?? 0
        isForward = (panes.firstIndex(of: paneId) ?? 0) >= from
        if model.select(paneId) {
            model.keyboard.handOver()
        }
    }

    // gives the keyboard the moves that go somewhere now (``moves``), each of the others left to the program
    private func installMoves() {
        let going = moves
        var shortcuts = TerminalShortcuts()
        if going.pane {
            shortcuts.nextPane = { move(forward: true) }
            shortcuts.previousPane = { move(forward: false) }
        }
        if going.session {
            shortcuts.nextSession = { moveSession(forward: true) }
            shortcuts.previousSession = { moveSession(forward: false) }
        }
        model.keyboard.shortcuts = shortcuts
    }

    private func move(forward: Bool) {
        guard let next = model.neighbor(forward: forward) else {
            return
        }
        select(next)
        isForward = forward
    }

    // ends the session, and closes the view once it ended: the listing may have dropped it first, leaving the view on
    // the session gone rather than let go (a close the view asked for already changes nothing)
    private func end() {
        Task {
            if await model.end() {
                actions.close()
            }
        }
    }

    private func duplicate() {
        model.duplicate(then: actions.open)
    }

    private func openLinked(_ sessionId: String) {
        model.openLinked(sessionId, then: actions.open)
    }

    private func moveSession(forward: Bool) {
        model.moveSession(forward: forward, then: actions.open)
    }
}
