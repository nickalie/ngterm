import SwiftUI

/// Settings' form, under the pages that Settings pushes.
///
/// While a pushed page takes it out of the window, it stays as it was (``FormFacts``). What changed meanwhile shows
/// once it is back in the window.
internal struct SettingsForm: View {
    internal let model: SettingsModel
    /// The version of the loaded core.
    internal let coreVersion: String
    /// Shows the public half of the key with the id given.
    internal let onShow: @MainActor (String) -> Void
    /// Asks to export the private half of the key with the id given.
    internal let onExport: @MainActor (String) -> Void
    /// Opens the import.
    internal let onImport: @MainActor () -> Void
    // what the form shows while it is out of the window; nil while it is in one
    @State private var covered: FormFacts?

    internal var body: some View {
        let facts = covered ?? FormFacts(model)
        Form {
            TerminalSection(model: model)
            ChoiceSections(model: model)
            ConnectionsSection(model: model)
            AgentsSection(model: model)
            NotificationsSection(model: model, facts: facts)
            ClipboardSection(model: model, facts: facts)
            KeysSection(model: model, facts: facts, onShow: onShow, onExport: onExport, onImport: onImport)
            if model.hasLog {
                DiagnosticsSection()
            }
            AboutSection(coreVersion: coreVersion)
        }
        .accessibilityIdentifier("settings-form")
        .background {
            WindowPresence { isInWindow in
                covered = isInWindow ? nil : FormFacts(model)
            }
            .frame(width: 0, height: 0)
            .accessibilityHidden(true)
        }
    }
}
