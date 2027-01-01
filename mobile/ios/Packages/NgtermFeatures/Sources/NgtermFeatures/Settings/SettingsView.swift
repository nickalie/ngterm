import NgtermDesign
import SwiftUI

/// Settings (mobile/android's `SettingsRoute`), a sheet with a `Form`: the terminal (a live sample over its text size,
/// font and colors, and keeping the screen on), the appearance, the extra keys, the connection timeout, the agents'
/// chat view, the notifications, the machines trusted with the clipboard, the keys, and the loaded core's version;
/// Done closes it.
///
/// It pushes a key's public half (with Use for every machine under it), the import, and, once the device's owner has
/// unlocked it, a key's export, which locks again however its screen is left. A key just made or brought opens its
/// public half in place of where Settings was, after a page that comes or goes has settled (``NewKeyOpener``). Whether
/// the app may notify is read again each time the app comes back to the foreground, so a change in the system's
/// settings shows. A change the stores couldn't keep shows as a banner at the sheet's foot until it is dismissed.
public struct SettingsView: View {
    @Environment(\.dismiss)
    private var dismiss

    private let coreVersion: String
    @State private var model: SettingsModel
    @State private var navigation: SettingsNavigation

    /// The body of the view.
    public var body: some View {
        // it reads nothing that changes but the path: SwiftUI drops a page set soon after other passes of this body
        NavigationStack(path: pages) {
            SettingsForm(model: model, coreVersion: coreVersion) { keyId in
                navigation.path.append(.publicKey(keyId))
            } onExport: { keyId in
                startExport(keyId)
            } onImport: {
                model.startImport()
                navigation.path.append(.importKey)
            }
            .background {
                presence(of: nil)
            }
            .modifier(ExportNotices(model: model.export, onUnlocked: showExport))
            .navigationTitle(String(localized: "Settings"))
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button(String(localized: "Done")) {
                        dismiss()
                    }
                    .accessibilityIdentifier("settings-done")
                }
            }
            .navigationDestination(for: SettingsPage.self) { page in
                destination(page)
                    .background {
                        presence(of: page)
                    }
            }
        }
        .ngtermTheme()
        .modifier(FailureBanner(model: model))
        .onAppear {
            navigation.shown()
        }
        .modifier(PermissionReads(model: model))
        .onDisappear {
            model.export.close()
            model.closeImport()
        }
        .modifier(NewKeyOpener(model: model, navigation: navigation, onOpen: showNewKey))
    }

    // the pushed pages, as the stack changes them: leaving the export locks it, and leaving the import empties its
    // passphrase before the page goes
    private var pages: Binding<[SettingsPage]> {
        Binding {
            navigation.path
        } set: { pages in
            navigation.path = pages
            if !pages.contains(where: \.isExport) {
                model.export.close()
            }
            if !pages.contains(.importKey) {
                model.closeImport()
            }
        }
    }

    // the import over Settings' model
    private var importWork: ImportKeyWork {
        let settings = model
        return ImportKeyWork(
            state: {
                (settings.work.isImporting, settings.work.importProblem)
            },
            importKey: { bytes, passphrase in
                await settings.importKey(privateKey: &bytes, passphrase: passphrase)
            },
            unreadable: {
                settings.unreadable()
            },
            passphrase: Binding {
                settings.importPassphrase
            } set: { text in
                settings.importPassphrase = text
            }
        )
    }

    /// Settings over `graph`, saying `coreVersion` is the loaded core's.
    public init(graph: AppGraph, coreVersion: String) {
        self.init(model: SettingsModel(graph: graph), coreVersion: coreVersion)
    }

    /// Settings over `model` (a test's, read ahead), saying `coreVersion` is the loaded core's.
    internal init(model: SettingsModel, coreVersion: String) {
        self.coreVersion = coreVersion
        _model = State(initialValue: model)
        _navigation = State(initialValue: SettingsNavigation(diagnostics: model.diagnostics))
    }

    // opens a key just made or brought in place of what showed; an export it replaces locks again
    private func showNewKey(_ keyId: String) {
        let heldExport = navigation.path.contains(where: \.isExport)
        navigation.path = [.publicKey(keyId)]
        model.closeImport()
        if heldExport {
            model.export.close()
        }
    }

    // tells the stack when the screen of `page`, nil for the form, is up; a new key whose page is the top then shows
    private func presence(of page: SettingsPage?) -> some View {
        ScreenPresence { screen, isUp in
            navigation.screen(of: page, isUp: isUp) { [weak screen] in
                screen?.isLeaving ?? false
            }
            if navigation.isSettled, let keyId = model.newKey, page == .publicKey(keyId) {
                model.newKeyShown()
            }
        }
        .id(page)
        .frame(width: 0, height: 0)
        .accessibilityHidden(true)
    }

    // asks the owner to unlock `keyId`, and shows its export once they did
    private func startExport(_ keyId: String) {
        Task {
            if await model.export.start(keyId: keyId) {
                showExport()
            }
        }
    }

    // pushes the export of the key its owner has just unlocked
    private func showExport() {
        if let keyId = model.export.work.keyId, !navigation.path.contains(where: \.isExport) {
            navigation.path.append(.exportKey(keyId))
        }
    }

    @ViewBuilder
    private func destination(_ page: SettingsPage) -> some View {
        switch page {
        case .importKey:
            ImportKeyView(work: importWork)

        case .exportKey(let keyId):
            if let item = model.keys.first(where: { $0.id == keyId }), model.export.work.keyId == keyId {
                ExportKeyView(model: model.export, key: item.key)
            } else {
                // the key is locked again, or gone: there is nothing to show
                Color(uiColor: .systemGroupedBackground)
            }

        case .publicKey(let keyId):
            if let item = model.keys.first(where: { $0.id == keyId }) {
                PublicKeyView(key: item.key) {
                    SwitchMachines(item: item) {
                        model.useEverywhere(keyId)
                    }
                }
            } else {
                // the key is gone: there is nothing to show
                Color(uiColor: .systemGroupedBackground)
            }

        case .logs:
            if let logs = model.makeLogs() {
                LogsView(model: logs)
            }
        }
    }
}
