import NgtermDesign
import NgtermTerminal
import SwiftUI

/// Text for a pane's terminal, written whole before it goes there (mobile/android's `ComposeSheet`, upstream's
/// `ComposeSheet`): more than one line, with dictation and what else the keyboard has.
///
/// Insert pastes it with no Enter after it; text that could run a command asks first, as any paste. Cancel gives the
/// text up; a swipe keeps it for the next Compose text on its pane.
internal struct ComposeSheet: View {
    /// What the sheet's buttons do.
    internal struct Actions {
        /// Insert, or the user's yes to text that could run a command (`true`).
        internal let insert: @MainActor (Bool) -> Void
        /// Cancel.
        internal let cancel: @MainActor () -> Void
    }

    internal let composer: Composer
    internal let session: String
    /// Why the text can't go into its terminal now, if it can't.
    internal let block: ComposeBlock?
    internal let actions: Actions

    internal var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: Spacing.medium) {
                ComposeEditor(text: text)
                    .padding(Spacing.small)
                    .background(
                        Color(uiColor: .secondarySystemGroupedBackground),
                        in: RoundedRectangle(cornerRadius: Radius.medium, style: .continuous)
                    )
                if let reason {
                    Text(reason.words)
                        .font(Typography.note)
                        .foregroundStyle(Palette.secondaryText.color)
                        .accessibilityIdentifier("compose-reason")
                }
            }
            .padding(Spacing.large)
            .background(Color(uiColor: .systemGroupedBackground))
            .navigationTitle(String(localized: "Text for \(session)"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                toolbar
            }
        }
        .onChange(of: reason) { _, reason in
            if let reason {
                AccessibilityNotification.Announcement(reason.words).post()
            }
        }
        .alert(PasteConfirmation.title, isPresented: confirming) {
            Button(String(localized: "Cancel"), role: .cancel, action: composer.refuse)
            Button(String(localized: "Paste")) {
                actions.insert(true)
            }
        } message: {
            Text(PasteConfirmation.message(for: composer.text))
        }
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItem(placement: .cancellationAction) {
            Button(String(localized: "Cancel"), action: actions.cancel)
                .accessibilityIdentifier("compose-cancel")
        }
        ToolbarItem(placement: .confirmationAction) {
            Button(String(localized: "Insert")) {
                actions.insert(false)
            }
            .disabled(composer.text.isEmpty || block != nil)
            .accessibilityIdentifier("compose-insert")
        }
    }

    // a refused insert says why too, but may be tried again
    private var reason: ComposeBlock? {
        block ?? composer.refusal
    }

    private var text: Binding<String> {
        Binding {
            composer.text
        } set: { typed in
            composer.write(typed)
        }
    }

    private var confirming: Binding<Bool> {
        Binding {
            composer.isConfirming
        } set: { isShown in
            if !isShown {
                composer.refuse()
            }
        }
    }
}
