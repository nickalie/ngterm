import Foundation
import Testing

@testable import NgtermTerminal

/// A held key's repeat: its timing is Android's, and no run comes before its time.
@MainActor
@Suite("a held key's repeat")
internal struct KeyRepeatTests {
    /// The times after the start at which a repeat ran its action.
    @MainActor
    private final class Runs {
        let start = ContinuousClock.now
        var times: [Duration] = []

        func run() {
            times.append(ContinuousClock.now - start)
        }

        deinit {
            // nothing to release
        }
    }

    // enough runs that several come at the interval
    private static let runCount = 5

    // each run comes no sooner after the last (or the start) than its gap: `gaps`, then the interval
    private static func expect(_ times: [Duration], gaps: [TimeInterval]) {
        #expect(times.count >= runCount, "\(times)")
        let starts = [Duration.zero] + times.dropLast()
        for (index, (time, start)) in zip(times, starts).enumerated() {
            let gap = index < gaps.count ? gaps[index] : KeyRepeat.interval
            #expect(time - start >= .seconds(gap), "run \(index): \(times)")
        }
    }

    @Test("a key acts after a 100 ms hold, repeats after 400 ms, then every 50 ms (mobile/android's extra keys)")
    internal func timing() {
        #expect(KeyRepeat.hold == 0.1)
        #expect(KeyRepeat.delay == 0.4)
        #expect(KeyRepeat.interval == 0.05)
    }

    @Test("a held key runs again no earlier than the delay, then no sooner than an interval after each run")
    internal func start() async {
        let repeats = KeyRepeat()
        let runs = Runs()
        repeats.start { runs.run() }
        await Eventually.until { runs.times.count >= Self.runCount }
        repeats.stop()
        Self.expect(runs.times, gaps: [KeyRepeat.delay])
    }

    @Test("a key not acted on yet runs no earlier than the hold, then the delay, then an interval after each run")
    internal func startHeld() async {
        let repeats = KeyRepeat()
        let runs = Runs()
        repeats.startHeld { runs.run() }
        await Eventually.until { runs.times.count >= Self.runCount }
        repeats.stop()
        Self.expect(runs.times, gaps: [KeyRepeat.hold, KeyRepeat.delay - KeyRepeat.hold])
    }

    @Test("a stopped repeat runs no more")
    internal func stop() async throws {
        let repeats = KeyRepeat()
        let runs = Runs()
        repeats.start { runs.run() }
        await Eventually.until { !runs.times.isEmpty }
        repeats.stop()
        let count = runs.times.count
        try await Task.sleep(for: .milliseconds(200))
        #expect(runs.times.count == count)
    }
}
