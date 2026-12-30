#if DEBUG
    import Dispatch
    import notify
    import Synchronization

    /// What a UI test tells the fake worlds it has seen, so a scripted step that would end a state the test still has
    /// to look at waits for the test instead of a clock: the test posts the cue's Darwin notification
    /// (`FakeApp.cue`), and ``next(_:)`` returns once one has come that no earlier call took.
    ///
    /// The app listens from launch, so a cue posted before its step asks for it waits banked.
    ///
    /// Darwin notifications coalesce: posts of one name that come before the app's callback runs reach it as one, so
    /// they bank one step, not one each. A test therefore posts a cue again only after it has seen what the previous
    /// post of that cue let on (ChatTests posts `chat-drop` once it sees the card, `chat-back` once it sees the strip,
    /// `chat-reply` once it has typed the next prompt while the first is on its way;
    /// DuplicateSessionTests posts `duplicate-lands` once it sees a Duplicate under way, then again for the next one
    /// only after it sees the first copy).
    internal final class FakeCues: Sendable {
        /// The cues, by the Darwin notification's name.
        internal enum Cue: String, CaseIterable, Sendable {
            /// The session's origin asks whether to deploy.
            case askComes = "com.nickalie.ngterm.fake-cue.ask-comes"
            /// The chat's link drops.
            case chatDrop = "com.nickalie.ngterm.fake-cue.chat-drop"
            /// The chat's link comes back.
            case chatBack = "com.nickalie.ngterm.fake-cue.chat-back"
            /// The agent replies to the prompt that ends "take your time".
            case chatReply = "com.nickalie.ngterm.fake-cue.chat-reply"
            /// The Duplicate under way lands.
            case duplicateLands = "com.nickalie.ngterm.fake-cue.duplicate-lands"
            /// The listings of sessions held so far land.
            case listingLands = "com.nickalie.ngterm.fake-cue.listing-lands"
            /// The link of the session's first pane drops.
            case paneDrop = "com.nickalie.ngterm.fake-cue.pane-drop"
            /// The connection of the page session comes back.
            case pageBack = "com.nickalie.ngterm.fake-cue.page-back"
            /// The connection of the page session drops.
            case pageLost = "com.nickalie.ngterm.fake-cue.page-lost"
            /// The origin takes back the page over the session.
            case pageTaken = "com.nickalie.ngterm.fake-cue.page-taken"
            /// The machine's user confirms the digits of a pairing.
            case pairingConfirmed = "com.nickalie.ngterm.fake-cue.pairing-confirmed"
            /// The session is closed on its origin: its stream ends it for good.
            case sessionEnd = "com.nickalie.ngterm.fake-cue.session-end"
        }

        private struct Line {
            var banked = 0
            var waiting: [CheckedContinuation<Void, Never>] = []
        }

        private let lines = Mutex<[Cue: Line]>([:])

        /// Listens for every cue, for as long as the app runs.
        internal init() {
            for cue in Cue.allCases {
                var token: Int32 = 0
                notify_register_dispatch(cue.rawValue, &token, DispatchQueue.global()) { [weak self] _ in
                    self?.came(cue)
                }
            }
        }

        /// Returns once `cue` has come, each callback (posts the system coalesced count as one) taken by one call.
        internal func next(_ cue: Cue) async {
            await withCheckedContinuation { waiter in
                let banked = lines.withLock { lines in
                    if lines[cue, default: Line()].banked > 0 {
                        lines[cue, default: Line()].banked -= 1
                        return true
                    }
                    lines[cue, default: Line()].waiting.append(waiter)
                    return false
                }
                if banked {
                    waiter.resume()
                }
            }
        }

        /// Whether a post of `cue` waits for a step to take it.
        internal func isBanked(_ cue: Cue) -> Bool {
            lines.withLock { ($0[cue]?.banked ?? 0) > 0 }
        }

        private func came(_ cue: Cue) {
            let waiter = lines.withLock { lines -> CheckedContinuation<Void, Never>? in
                guard lines[cue, default: Line()].waiting.isEmpty else {
                    return lines[cue, default: Line()].waiting.removeFirst()
                }
                lines[cue, default: Line()].banked += 1
                return nil
            }
            waiter?.resume()
        }

        deinit {
            // nothing to release: the app's lifetime bounds the registrations
        }
    }

#endif
