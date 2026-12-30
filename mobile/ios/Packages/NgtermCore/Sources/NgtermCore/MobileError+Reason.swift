import NgtermCoreBindings

extension MobileError {
    /// The words for the failure, as one sentence with no id of the app's: what it shows under a machine or over a
    /// listing.
    public var reason: String {
        switch self {
        case .Unreachable(let reason), .Remote(let reason):
            Sentence.of(reason)

        case .Cancelled:
            "This was cancelled."

        case .Stopped:
            "The app must restart to do this."

        case .NotConnected:
            "The machine is not connected."

        case .NotListed:
            "The session is no longer in the machine's list."
        }
    }
}
