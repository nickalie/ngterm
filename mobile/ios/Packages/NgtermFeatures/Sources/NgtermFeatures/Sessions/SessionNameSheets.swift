import NgtermDesign
import SwiftUI

/// The sheets of a machine's sessions screen that take a name: New session's and Rename session's.
///
/// A session that New session creates goes to `onCreated`.
internal struct SessionNameSheets: ViewModifier {
    internal let model: SessionsModel
    internal let machine: String
    internal let onCreated: @MainActor (String) -> Void

    private var isNamingSession: Binding<Bool> {
        Binding {
            model.newSession != nil
        } set: { isShown in
            if !isShown {
                model.closeNewSession()
            }
        }
    }

    private var isRenaming: Binding<Bool> {
        Binding {
            model.renaming != nil
        } set: { isShown in
            if !isShown {
                model.closeRename()
            }
        }
    }

    internal func body(content: Content) -> some View {
        content
            .sheet(isPresented: isNamingSession) {
                if let newSession = model.newSession {
                    NewSessionSheet(
                        machine: machine,
                        state: newSession,
                        isHeld: model.isCreateUnderWay
                    ) { name in
                        model.create(name: name, then: onCreated)
                    } onCancel: {
                        model.closeNewSession()
                    }
                    .ngtermTheme()
                }
            }
            .sheet(isPresented: isRenaming) {
                if let renaming = model.renaming {
                    RenameSessionSheet(machine: machine, state: renaming) { name in
                        model.rename(to: name)
                    } onCancel: {
                        model.closeRename()
                    }
                    .ngtermTheme()
                }
            }
    }
}
