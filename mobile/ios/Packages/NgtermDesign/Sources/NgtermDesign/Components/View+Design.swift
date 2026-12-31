import SwiftUI

extension View {
    /// The app's prominent button: filled with the tint, its label in ``Palette/onTint``.
    ///
    /// The label reads in light, dark and Increase Contrast alike, where the system's white would not on the dark
    /// side's copper. The large control size makes the button itself (what a tap lands in) at least 44 pt tall: a
    /// frame around a `Button` would add room, not touch.
    public func prominentAction() -> some View {
        buttonStyle(.borderedProminent)
            .controlSize(.large)
            .foregroundStyle(Palette.onTint.color)
    }

    /// The view in `color`, or in the row's own foreground when its row is selected (an iPad's sidebar draws the
    /// selection in the tint, on which the app's colors don't read).
    public func rowForeground(_ color: Color) -> some View {
        modifier(RowForeground(color: color))
    }

    /// The view hidden from VoiceOver while `isHidden`, and left as it is otherwise.
    ///
    /// `accessibilityHidden(false)` doesn't leave it: it can show what a view inside it, or around it, hides.
    public func hiddenFromVoiceOver(when isHidden: Bool) -> some View {
        accessibilityHidden(true, isEnabled: isHidden)
    }

    /// The view under `cover` when there is one: hidden from VoiceOver, which reads the cover instead.
    ///
    /// Both are hidden while `isHidden`: something else covers them.
    public func covered(by cover: Cover?, isHidden: Bool = false) -> some View {
        hiddenFromVoiceOver(when: isHidden || cover != nil)
            .overlay {
                if let cover {
                    cover.hiddenFromVoiceOver(when: isHidden)
                }
            }
    }

    /// Asks before what can't be undone: a dialog titled `title` with `message`, its destructive button, and Cancel.
    ///
    /// The destructive button repeats the action's words (`action.title`: "End session" is confirmed by "End
    /// session"). Safe actions don't ask.
    public func confirmingDestructive(
        _ title: String,
        isPresented: Binding<Bool>,
        message: String,
        action: RowAction
    ) -> some View {
        confirmationDialog(title, isPresented: isPresented, titleVisibility: .visible) {
            Button(action.title, role: .destructive, action: action.perform)
                .disabled(!action.isEnabled)
            Button(String(localized: "Cancel", bundle: .module), role: .cancel) {
                // Cancel only closes the dialog
            }
        } message: {
            Text(message)
        }
    }

    /// The app's look on a view tree: copper as the tint, and the bundled fonts registered.
    public func ngtermTheme() -> some View {
        Fonts.register()
        return tint(Palette.tint.color)
    }
}
