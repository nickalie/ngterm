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

    @Test("a key acts after a 100 ms hold, repeats after 400 ms, then every 50 ms (mobile/android's extra keys)")
    internal func timing() {
        #expect(KeyRepeat.hold == 0.1)
        #expect(KeyRepeat.delay == 0.4)
        #expect(KeyRepeat.interval == 0.05)
    }

    @Test("a held key runs again no earlier than the delay, then no earlier than each interval")
    internal func start() async {
        let repeats = KeyRepeat()
        let runs = Runs()
        repeats.start { runs.run() }
        await Eventually.until { runs.times.count >= 2 }
        repeats.stop()
        #expect(runs.times.count >= 2)
        #expect(runs.times.first.map { $0 >= .seconds(KeyRepeat.delay) } == true, "\(runs.times)")
        #expect(
            runs.times.dropFirst().first.map { $0 >= .seconds(KeyRepeat.delay + KeyRepeat.interval) } == true,
            "\(runs.times)"
        )
    }

    @Test("a key not acted on yet runs no earlier than the hold, then the delay, then each interval")
    internal func startHeld() async {
        let repeats = KeyRepeat()
        let runs = Runs()
        repeats.startHeld { runs.run() }
        await Eventually.until { runs.times.count >= 3 }
        repeats.stop()
        let bounds = [KeyRepeat.hold, KeyRepeat.delay, KeyRepeat.delay + KeyRepeat.interval]
        #expect(runs.times.count >= 3)
        for (time, bound) in zip(runs.times, bounds) {
            #expect(time >= .seconds(bound), "\(runs.times)")
        }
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
