import NgtermDesign
import SwiftUI

/// Why a change in Settings couldn't be kept, as a banner at the foot until it is dismissed.
internal struct FailureBanner: ViewModifier {
    internal let model: SettingsModel

    internal func body(content: Content) -> some View {
        content.safeAreaInset(edge: .bottom) {
            if let failure = model.failure {
                Banner(.failed, message: failure) {
                    model.dismissFailure()
                }
                .padding(Spacing.large)
            }
        }
    }
}
