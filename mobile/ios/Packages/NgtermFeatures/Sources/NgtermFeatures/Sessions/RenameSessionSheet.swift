import NgtermDesign
import SwiftUI

/// Rename session: the session's name in a field, and Rename.
///
/// While the rename runs Rename gives way to a spinner and the field holds still; Cancel closes the sheet and the
/// rename goes on, its new name only listed. What went wrong shows under the field, which keeps its text for another
/// try.
internal struct RenameSessionSheet: View {
    internal let machine: String
    internal let state: RenameState
    internal let onRename: @MainActor (String) -> Void
    internal let onCancel: @MainActor () -> Void
    @State private var name: String

    internal var body: some View {
        NavigationStack {
            Form {
                Section {
                    // built as the New session sheet's field is, at least 44 pt tall, and not focused on its own
                    VStack {
                        TextField(String(localized: "Name"), text: $name, axis: .horizontal)
                            .font(Typography.address)
                            .frame(minHeight: Spacing.hitTarget)
                    }
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.done)
                    .disabled(state.isRunning)
                    .onSubmit(rename)
                    .accessibilityIdentifier("rename-session-name")
                } header: {
                    FormHint(String(localized: "Name"), .header)
                } footer: {
                    if let failure = state.failure {
                        InlineProblem(failure)
                    } else {
                        FormHint(String(localized: "The session keeps running on \(machine)."), .note)
                    }
                }
            }
            .navigationTitle(String(localized: "Rename session"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(String(localized: "Cancel"), action: onCancel)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if state.isRunning {
                        ProgressView()
                            .accessibilityLabel(String(localized: "Renaming"))
                    } else {
                        Button(String(localized: "Rename"), action: rename)
                            .disabled(!state.takesRename(name))
                            .accessibilityIdentifier("rename-session")
                    }
                }
            }
        }
    }

    /// The sheet for `state` on the machine named `machine`, its field holding the session's name.
    internal init(
        machine: String,
        state: RenameState,
        onRename: @escaping @MainActor (String) -> Void,
        onCancel: @escaping @MainActor () -> Void
    ) {
        self.machine = machine
        self.state = state
        self.onRename = onRename
        self.onCancel = onCancel
        _name = State(initialValue: state.name)
    }

    private func rename() {
        if state.takesRename(name) {
            onRename(name)
        }
    }
}
