/// How many times a call was made: a composer asking for its catalog, a prompt field asking whether it takes the
/// keyboard.
@MainActor
internal final class FetchCount {
    internal var count = 0

    deinit {
        // nothing to release
    }
}
