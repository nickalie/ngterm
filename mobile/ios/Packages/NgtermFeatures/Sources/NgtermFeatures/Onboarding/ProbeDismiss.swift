import Foundation
import SwiftUI

/// Probe 2632: how a page lets the keyboard go, by a launch argument.
internal enum ProbeDismiss {
    @MainActor internal static var mode: ScrollDismissesKeyboardMode {
        ProcessInfo.processInfo.arguments.contains("-ngterm-probe-immediately") ? .immediately : .interactively
    }
}
