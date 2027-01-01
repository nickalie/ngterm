import Observation

/// Settings' stack of pages, which tells the log each page it shows as it is set, before the page appears: a page
/// that reads the log (Logs) finds its own line there.
@preconcurrency
@MainActor
@Observable
internal final class SettingsNavigation {
    /// The pages pushed over Settings' form.
    internal var path: [SettingsPage] = [] {
        didSet {
            note()
        }
    }
    // the page whose screen is up, nil for the form, and whether one is: none is while pages come and go
    private var upPage: SettingsPage?
    private var isUp = false
    @ObservationIgnored private var isUpLeaving: @MainActor () -> Bool = { false }
    @ObservationIgnored private let diagnostics: Diagnostics
    // the page the log was last told
    @ObservationIgnored private var noted: String?

    /// Whether the top of ``path`` is up: false while the stack comes up or changes its pages.
    internal var isSettled: Bool {
        isUp && upPage == path.last
    }

    /// Whether a Back that the path does not show yet has begun to take the top away.
    ///
    /// The stack writes the path of that Back over a page set now.
    internal var isTopLeaving: Bool {
        isUpLeaving()
    }

    /// A stack over the form, telling `diagnostics`.
    internal init(diagnostics: Diagnostics) {
        self.diagnostics = diagnostics
    }

    /// Settings came up on its form, or a page.
    internal func shown() {
        noted = nil
        note()
    }

    /// The screen of `page`, nil for the form, is up, or starts to go; `isLeaving` says if a Back has begun to take it.
    internal func screen(
        of page: SettingsPage?,
        isUp isNowUp: Bool,
        isLeaving: @escaping @MainActor () -> Bool
    ) {
        if isNowUp {
            upPage = page
            isUp = true
            isUpLeaving = isLeaving
        } else if upPage == page {
            isUp = false
        }
    }

    private func note() {
        let page = path.last?.logName ?? "home"
        guard page != noted else {
            return
        }
        noted = page
        diagnostics.info(.nav, "settings page=\(page)")
    }

    deinit {
        // nothing to release
    }
}
