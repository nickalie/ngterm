import NgtermPlatform
import SwiftUI

/// The sign-in that a connect of `machine` waits for (``SignInPage``); swiping the sheet away cancels the connect.
internal struct SignInSheet: View {
    internal let machine: StoredMachine
    internal let message: String
    internal let url: String
    internal let onCancel: @MainActor () -> Void

    internal var body: some View {
        NavigationStack {
            SignInPage(machine: machine, message: message, url: url, onCancel: onCancel)
        }
    }
}
