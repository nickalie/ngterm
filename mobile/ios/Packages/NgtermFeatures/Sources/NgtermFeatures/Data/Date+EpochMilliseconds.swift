import Foundation

extension Date {
    private static let millisecondsPerSecond = 1_000.0

    /// The time as the core counts it: milliseconds since the epoch.
    internal var epochMilliseconds: Int64 {
        Int64((timeIntervalSince1970 * Self.millisecondsPerSecond).rounded())
    }
}
