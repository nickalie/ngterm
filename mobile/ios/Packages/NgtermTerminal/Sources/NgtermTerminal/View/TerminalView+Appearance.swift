import NgtermCore

extension TerminalView {
    /// Whether typing may go here: nothing covers the terminal. A covered one's cursor doesn't blink.
    public var takesInput: Bool {
        get { blink.takesInput }
        set { blink.takesInput = newValue }
    }

    /// Gives the pane the appearance, `dark` or light (the app's, or the side of a machine's palette), which its
    /// terminal reports to programs that ask.
    ///
    /// The pane reports a change only, so the same appearance given again sends nothing.
    public func setAppearance(dark: Bool) {
        pane.setColorScheme(scheme: dark ? .dark : .light)
    }
}
