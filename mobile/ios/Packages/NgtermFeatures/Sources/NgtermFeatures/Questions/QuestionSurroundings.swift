/// What a held question's form shows beside the ask itself: its session's name, the terminal's text around the
/// question, where the answer stands, the seconds until its time is up, and the way to its session.
internal struct QuestionSurroundings {
    internal let session: String
    internal let context: String?
    internal let answering: Answering
    internal let secondsLeft: Int?
    internal let onOpenSession: @MainActor () -> Void
}
