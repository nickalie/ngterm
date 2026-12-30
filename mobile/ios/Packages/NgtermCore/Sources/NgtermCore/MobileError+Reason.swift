import NgtermCoreBindings

extension MobileError {
    /// The words for the failure, as the core gives them and with no id of the app's: what it shows under a machine or
    /// over a listing.
    public var reason: String {
        switch self {
        case .Unreachable(let reason), .Remote(let reason):
            reason

        case .Cancelled:
            "the call was cancelled"

        case .Stopped:
            "the core has stopped"

        case .NotConnected:
            "the machine is not connected"

        case .NotListed:
            "the session is not in the machine's last listing"
        }
    }
}
