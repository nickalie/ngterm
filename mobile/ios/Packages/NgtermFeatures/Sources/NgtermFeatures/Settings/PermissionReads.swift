import SwiftUI

/// Reads whether the app may notify as Settings comes up, and again each time the app comes back to the foreground.
internal struct PermissionReads: ViewModifier {
    @Environment(\.scenePhase)
    private var scenePhase

    internal let model: SettingsModel

    internal func body(content: Content) -> some View {
        content
            .task {
                await model.readPermission()
            }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active {
                    Task {
                        await model.readPermission()
                    }
                }
            }
    }
}
