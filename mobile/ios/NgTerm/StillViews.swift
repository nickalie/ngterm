#if DEBUG
    import ObjectiveC
    import UIKit

    /// UIKit's view animations, held off for the UI tests (``AppDelegate/stillArgument``).
    internal enum StillViews {
        /// Turns the view animations off, and keeps them off when something else turns them on.
        ///
        /// `UIView.setAnimationsEnabled(false)` alone does not hold: UIKit turns them on again around some changes of
        /// its own, as when an iPad's sheet follows the keyboard.
        ///
        /// - Returns: what lets them go, as they were before.
        @MainActor
        @discardableResult
        internal static func hold() -> @MainActor () -> Void {
            let wasEnabled = UIView.areAnimationsEnabled
            UIView.setAnimationsEnabled(false)
            let setter = #selector(UIView.setAnimationsEnabled(_:))
            guard let method = class_getClassMethod(UIView.self, setter) else {
                preconditionFailure("UIView has no \(setter)")
            }
            let ignored: @convention(block) (AnyObject, ObjCBool) -> Void = { _, _ in
                // they stay off
            }
            let system = method_setImplementation(method, imp_implementationWithBlock(ignored))
            return {
                method_setImplementation(method, system)
                UIView.setAnimationsEnabled(wasEnabled)
            }
        }
    }
#endif
