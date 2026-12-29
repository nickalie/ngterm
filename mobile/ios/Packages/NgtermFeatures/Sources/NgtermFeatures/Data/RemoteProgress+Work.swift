import NgtermCore
import NgtermDesign

extension RemoteProgress {
    /// The progress as a row's line shows it.
    internal var work: WorkProgress {
        switch state {
        case "error":
            WorkProgress(.failed, percent: percent.map(Int.init))

        case "pause":
            WorkProgress(.paused, percent: percent.map(Int.init))

        case "indeterminate":
            WorkProgress(.working)

        default:
            WorkProgress(.working, percent: percent.map(Int.init))
        }
    }
}
