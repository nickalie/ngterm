import NgtermCore
import NgtermDesign
import NgtermTerminal
import SwiftUI

/// A pane's place in the session view (mobile/android's `PaneSlot`): its terminal once it is shown (the slot's first
/// size shows it), under its cover when it can't be used as it is; or, in chat view, its chat in the terminal's place,
/// the terminal still laid out under it at the slot's grid, unfocused and out of sight, so a chat action that takes
/// control lays the program out for this device, under no cover but a failed show's.
///
/// A turn of the pane to its terminal (`SessionModel.showTerminal(of:)`) draws that terminal focused at once, before
/// the view changes.
///
/// A page over the pane covers all of it (``PageCover``), and the pane takes no keyboard under it. Under a page,
/// over the pane or over the whole session (`isCovered`), VoiceOver reaches nothing of the pane.
///
/// The selected one (`isFocused`) draws its cursor as it is, the others' go hollow, and only it says its cursor's
/// line to VoiceOver. A touch on it, or its taking the focus, selects it; `swipe` takes a finger's sideways swipe (a
/// phone's next or previous pane), and `link` a tap on a session link.
internal struct PaneSlot: View {
    /// What a slot does, the same for every slot of a session.
    internal struct Actions {
        internal let model: SessionModel
        internal let keyboard: TerminalKeyboard
        internal let machine: String
        internal let look: TerminalLook
        internal let select: @MainActor (String) -> Void
        internal let swipe: (@MainActor (Bool) -> Void)?
        /// Opens the session of the same machine a session link tapped in a pane names, by its id.
        internal var link: (@MainActor (String) -> Void)?
        /// The session's name, as an ended pane's panel says it.
        internal var session = ""

        /// The same, a sideways drag only scrolling: one pane on screen of many is all a swipe moves between.
        internal var withoutSwipe: Self {
            Self(
                model: model,
                keyboard: keyboard,
                machine: machine,
                look: look,
                select: select,
                swipe: nil,
                link: link,
                session: session
            )
        }
    }

    @Environment(\.displayScale)
    private var displayScale

    internal let spot: PaneSpot
    internal let isFocused: Bool
    internal let actions: Actions
    /// Whether a page covers the whole session, and this pane with it.
    internal var isCovered = false

    internal var body: some View {
        GeometryReader { geometry in
            let size = geometry.size
            ZStack {
                actions.look.ground
                    .accessibilityHidden(true)
                if let shown = spot.shown {
                    // one terminal in both views, so the chat view's coming finds the keyboard handed over to it
                    let isChat = spot.isChatView
                    let isUnder = isChat || isUnderPage
                    let cover = isChat ? nil : veil(size: size)
                    terminal(shown, isChat: isUnder, isRead: !isUnder && cover == nil)
                        .opacity(isChat ? 0 : 1)
                        .allowsHitTesting(!isUnder)
                        .hiddenFromVoiceOver(when: isUnder || cover != nil)
                        .overlay {
                            if let cover {
                                grounded(cover)
                                    .hiddenFromVoiceOver(when: isUnder)
                            }
                        }
                    if isChat {
                        chatContent
                            .covered(by: veil(size: size), isHidden: isUnderPage)
                    }
                }
                if spot.shown == nil, let veil = veil(size: size) {
                    grounded(veil)
                        .hiddenFromVoiceOver(when: isUnderPage)
                } else if spot.shown == nil, spot.isChatView {
                    ChatLoading(machine: actions.machine)
                        .background(ChatGrounds.chat)
                        .hiddenFromVoiceOver(when: isUnderPage)
                }
                noticePanel
                pageCover
            }
            .task(id: showKey(size: size)) {
                if spot.shown == nil, spot.failure == nil, let grid = grid(fitting: size) {
                    actions.model.show(spot, size: grid)
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pane-\(spot.id)")
    }

    // the page over this pane alone
    private var page: OpenPage? {
        actions.model.graph.pages.page(over: spot.ref)
    }

    // whether a page covers the pane: its own, or the whole session's
    private var isUnderPage: Bool {
        isCovered || page != nil
    }

    @ViewBuilder private var pageCover: some View {
        if let page {
            PageCover(shown: page, pages: actions.model.graph.pages)
                // its grounds run into the safe area, where only half of the navigation bar would take their color
                .clipped()
                .hiddenFromVoiceOver(when: isCovered)
                .id(page.id)
        }
    }

    // a pane in chat view: its chat once open, the backlog's wait until then; a touch on it selects the pane
    @ViewBuilder private var chatContent: some View {
        let paneId = spot.id
        let select = actions.select
        Group {
            if let chat = spot.chat {
                chatScreen(chat)
                    .id(spot.ref)
            } else {
                ChatLoading(machine: actions.machine)
                    .background(ChatGrounds.chat)
            }
        }
        .simultaneousGesture(
            TapGesture().onEnded {
                select(paneId)
            }
        )
    }

    @ViewBuilder private var noticePanel: some View {
        if let notice, !isUnderPage {
            PaneNoticePanel(
                kind: notice,
                ground: actions.look.ground,
                onRetry: retryNow,
                onClose: actions.model.detach
            )
        }
    }

    // the panel along the pane's bottom: reconnecting with its reason, or its session ended
    private var notice: PaneNoticePanel.Kind? {
        switch spot.cover {
        case .reconnecting(let reason):
            .reconnecting(host: actions.machine, reason: reason)

        case .ended:
            .ended(name: actions.session, host: actions.machine)

        default:
            nil
        }
    }

    /// The pane's chat: its Show terminal and Answer in terminal turn the pane to its terminal, which takes the prompt
    /// field's keyboard (``SessionModel/showTerminal(of:)``).
    internal func chatScreen(_ chat: ChatModel) -> ChatScreen {
        let paneId = spot.id
        let model = actions.model
        return ChatScreen(chat: chat, machine: actions.machine, keyboard: actions.keyboard, isSelected: isFocused) {
            model.showTerminal(of: paneId)
        }
    }

    // what the show of a pane at `size` waits on
    private func showKey(size: CGSize) -> PaneShowKey {
        let waits = spot.shown == nil && spot.failure == nil
        return PaneShowKey(ref: spot.ref, width: size.width, height: size.height, waits: waits)
    }

    // the pane's terminal; under a chat (`isChat`) it is drawn unfocused and takes no keyboard, except as the pane
    // turns to it (`SessionModel.showTerminal(of:)`): it then takes the prompt field's keyboard and is drawn focused
    // before the view changes; `isRead` is whether VoiceOver reaches it
    private func terminal(_ shown: ShownPane, isChat: Bool, isRead: Bool) -> some View {
        let paneId = spot.id
        let select = actions.select
        let look = actions.look
        var opensLink: (@MainActor (RemoteSession) -> Void)?
        if let link = actions.link {
            opensLink = { link($0.id) }
        }
        return TerminalViewRepresentable(
            pane: shown.client,
            feed: shown.feed,
            palette: look.palette,
            textSize: look.textSize,
            faces: look.faces,
            focused: isFocused && !isChat
        )
        .keyboard(actions.keyboard)
        .onSelect { select(paneId) }
        .onSwipe(isChat ? nil : actions.swipe)
        .onSessionLink(opensLink)
        .readByVoiceOver(isRead)
        .readsAloud(!isChat && isFocused && spot.cover?.veils != true)
        .takesInput(!isChat && spot.cover == nil)
        .id(spot.ref)
    }

    private func retryNow() {
        actions.model.retryNow(spot)
    }

    // a veil over the terminal, the app's ground under it where the terminal's is no ground for the veil's text
    private func grounded(_ veil: Cover) -> some View {
        veil.background {
            if actions.look.isApart {
                Color(uiColor: .systemBackground)
                    .opacity(PaneCovers.apartGround)
                    .accessibilityHidden(true)
            }
        }
    }

    private func veil(size: CGSize) -> Cover? {
        guard let cover = spot.cover else {
            return nil
        }
        let model = actions.model
        let covered = spot
        return PaneCovers.veil(
            cover,
            machine: actions.machine,
            onTakeLead: { model.takeLead(covered) },
            onDetach: { model.detach() },
            onRetry: {
                if let grid = grid(fitting: size) {
                    model.retry(covered, size: grid)
                }
            },
            onRetryNow: { model.retryNow(covered) }
        )
    }

    // the grid the slot's size holds at the terminal's text size, as its view will lay it out
    private func grid(fitting size: CGSize) -> PaneSize? {
        TerminalFont(size: actions.look.textSize, faces: actions.look.faces).grid(fitting: size, scale: displayScale)
    }
}
