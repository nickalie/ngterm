import NgtermCore
import NgtermDesign
import SwiftUI
import UIKit

/// A page over what it covers: its bar, what the user must know of it, and its content.
///
/// Until the page has loaded once, its place shows that it loads, or why it did not with **Retry**; a load that fails
/// after that leaves what the page showed under a banner, whose **Retry** asks for what failed. A page that asks for
/// files says that a phone cannot give it any. An address that the page may not open itself is offered to the browser,
/// and nothing opens unasked.
internal struct PageCover: View {
    @Environment(\.openURL)
    private var openURL

    internal let shown: OpenPage
    internal let pages: Pages
    /// The machine's name when the page's connection went and the core tries again; `nil` while it is up.
    internal var reconnecting: String?

    internal var body: some View {
        VStack(spacing: 0) {
            PageBar(page: shown.page, actions: actions)
            notes
            content
        }
        .background(background)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("page-\(shown.page.name)")
        .onAppear {
            // the terminal under the page gives its keyboard back: nothing typed may reach it unseen
            UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
            AccessibilityNotification.Announcement(String(localized: "Page \(shown.page.name)")).post()
        }
        .alert(
            String(localized: "Open in the browser?"),
            isPresented: isOffering,
            presenting: shown.offer
        ) { address in
            Button(String(localized: "Open")) {
                if let url = URL(string: address) {
                    openURL(url)
                }
            }
            Button(String(localized: "Cancel"), role: .cancel) {
                // the binding forgets the address
            }
        } message: { address in
            Text(verbatim: address)
        }
    }

    private var actions: PageBar.Actions {
        PageBar.Actions(
            close: { pages.close(shown) },
            hide: { pages.hide(shown, true) },
            reload: { pages.reload(shown) },
            search: { pages.search(shown) },
            navigate: { pages.navigate(shown, forward: $0) }
        )
    }

    /// **Retry**, for the banner and for the place of a page that never loaded.
    internal var retry: RowAction {
        RowAction(String(localized: "Retry")) {
            pages.retry(shown)
        }
    }

    private var isOffering: Binding<Bool> {
        Binding {
            shown.offer != nil
        } set: { isShown in
            if !isShown {
                shown.offer = nil
            }
        }
    }

    private var background: Color {
        (RGB(parsing: shown.page.background) ?? .black).color
    }

    @ViewBuilder private var notes: some View {
        if let reconnecting {
            Banner(
                .connecting,
                message: String(localized: "Connection to \(reconnecting) lost"),
                note: String(localized: "Trying again. The page shows what it last loaded.")
            )
            .padding(Spacing.small)
        }
        if case .failed(let reason) = shown.page.load, shown.page.contentShown {
            Banner(
                .failed,
                message: String(localized: "The page couldn't be loaded"),
                note: Sentence.of(reason),
                action: retry
            )
            .padding(Spacing.small)
        }
        if shown.page.wantsFiles, !shown.isFilesNoteRead {
            Banner(
                .attention,
                message: String(localized: "This page asks for files"),
                note: String(localized: "You can't add files to a page on this device. Add them on a computer.")
            ) {
                shown.isFilesNoteRead = true
            }
            .padding(Spacing.small)
        }
    }

    private var content: some View {
        ZStack {
            if let browser = shown.browser {
                PageHost(content: browser.view)
                    .opacity(shown.page.contentShown ? 1 : 0)
                    .hiddenFromVoiceOver(when: !shown.page.contentShown)
            }
            if !shown.page.contentShown {
                Group {
                    if case .failed(let reason) = shown.page.load {
                        StatePanel.error(
                            String(localized: "\(shown.page.name) couldn't be loaded"),
                            message: Sentence.of(reason),
                            action: retry
                        )
                    } else {
                        StatePanel.loading(String(localized: "Loading \(shown.page.name)"))
                    }
                }
                .background(Color(uiColor: .systemBackground))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
