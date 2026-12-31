#if NGTERM_FAKES
    import Foundation
    import NgtermCore
    import Synchronization

    /// A ``PaneClient`` with no native library behind it, for the views' tests.
    ///
    /// It mirrors mobile/android's `FakePane`. ``frame(sinceSeq:)`` answers with what ``frames`` packs (a
    /// ``RowBufferWriter``'s bytes) for the seq asked, and throws ``PaneInputError/Closed`` while it is `nil`;
    /// ``resize(size:)`` and ``setColors(colors:scheme:)`` are kept in ``sizes``, and in ``colors`` and
    /// ``colorSchemes``, ``setCursor(style:blink:)`` in ``cursors``, and each seq asked in ``asked``;
    /// ``image(id:generation:)`` answers with ``images``, and keeps each key asked in ``imagesAsked``;
    /// ``sessionLink(at:)`` answers the session ``links`` holds for the cell. As the real terminal wakes (and the core
    /// reports a dirty pane) after a resize, new colors, a new cursor or a selection change, those call ``onWake``.
    /// Every method may be called from any thread.
    ///
    /// Input is kept in ``inputs``, in order, then goes to ``onInput``, and answered as the real terminal would:
    /// ``mouse(mouse:)`` reports only while ``tracking`` (the program asked for the mouse); ``wheel(wheel:)`` answers
    /// ``wheelOutcome``; ``paste(text:allowUnsafe:)`` refuses text with a line break unless allowed
    /// (``PaneSendOutcome/unsafe``, as Ghostty's paste protection does) and writes nothing for empty text;
    /// ``selectionText()`` is ``selection``. Input to a pane with no ``frames`` throws ``PaneInputError/Closed``.
    ///
    /// The chat's actions (``sendPrompt(text:)``, ``interrupt()``, ``answerApproval(approval:label:)``,
    /// ``answerQuestion(question:answers:)``) are kept in ``actions`` and answer ``outcome``, or throw ``actionError``
    /// when set; the next one waits at ``gate`` once taken, while a test holds one on its way, then at ``onAction``,
    /// a fake origin's reply to it.
    /// ``approvalLabels()`` answers ``labels``. A pane with no ``frames`` throws ``PaneInputError/Closed`` for these
    /// too.
    public final class FakePane: PaneClient {
        /// What packs a frame: the bytes for the frame after the seq given.
        public typealias Frames = @Sendable (UInt64) -> Data
        /// What answers for the pixels of an image.
        public typealias Images = @Sendable (FakeImageKey) -> PaneImage?

        private struct State {
            var frames: Frames?
            var images: Images?
            var imagesAsked: [FakeImageKey] = []
            var onWake: (@Sendable () -> Void)?
            var onInput: (@Sendable (FakeInput) -> Void)?
            var tracking = false
            var shiftCapture = false
            var wheelOutcome = PaneWheelOutcome.scrolled
            var selection: String?
            var sizes: [PaneSize] = []
            var colors: [PaneColors] = []
            var cursors: [FakePaneCursor] = []
            var colorSchemes: [PaneColorScheme] = []
            var links: [CellPoint: RemoteSession] = [:]
            var asked: [UInt64] = []
            var inputs: [FakeInput] = []
            var inputError: PaneInputError?
            var outcome = AgentInputOutcome.sent
            var actionError: PaneInputError?
            var labels: [String] = []
            var gate: FakeGate<Void>?
            var onAction: (@Sendable (FakeAction) async -> Void)?
            var actions: [FakeAction] = []
        }

        private let paneId: String
        private let state: Mutex<State>

        /// What packs its frames; `nil` makes it a pane with no terminal, which refuses frames and input.
        public var frames: Frames? {
            get { state.withLock { $0.frames } }
            set { state.withLock { $0.frames = newValue } }
        }

        /// What answers for the pixels of its images; `nil` has none.
        public var images: Images? {
            get { state.withLock { $0.images } }
            set { state.withLock { $0.images = newValue } }
        }

        /// The images whose pixels were asked for, in order.
        public var imagesAsked: [FakeImageKey] {
            state.withLock { $0.imagesAsked }
        }

        /// Runs after a resize, new colors and a selection change: a test points it at the view's dirty mark.
        public var onWake: (@Sendable () -> Void)? {
            get { state.withLock { $0.onWake } }
            set { state.withLock { $0.onWake = newValue } }
        }

        /// Runs with each input taken, once kept in ``inputs``: a fake world echoes it to the screen.
        public var onInput: (@Sendable (FakeInput) -> Void)? {
            get { state.withLock { $0.onInput } }
            set { state.withLock { $0.onInput = newValue } }
        }

        /// What every input is refused with, while set: the program doesn't read its input, say.
        public var inputError: PaneInputError? {
            get { state.withLock { $0.inputError } }
            set { state.withLock { $0.inputError = newValue } }
        }

        /// Whether the program takes pointer events.
        public var tracking: Bool {
            get { state.withLock { $0.tracking } }
            set { state.withLock { $0.tracking = newValue } }
        }

        /// Whether the program asked for the mouse with shift held too.
        public var shiftCapture: Bool {
            get { state.withLock { $0.shiftCapture } }
            set { state.withLock { $0.shiftCapture = newValue } }
        }

        /// Where a wheel turn goes.
        public var wheelOutcome: PaneWheelOutcome {
            get { state.withLock { $0.wheelOutcome } }
            set { state.withLock { $0.wheelOutcome = newValue } }
        }

        /// The selection's text as a copy takes it.
        public var selection: String? {
            get { state.withLock { $0.selection } }
            set { state.withLock { $0.selection = newValue } }
        }

        /// The grids it was given, in order.
        public var sizes: [PaneSize] {
            state.withLock { $0.sizes }
        }

        /// The colors it was given, in order.
        public var colors: [PaneColors] {
            state.withLock { $0.colors }
        }

        /// The cursors it was given, in order.
        public var cursors: [FakePaneCursor] {
            state.withLock { $0.cursors }
        }

        /// The sides it was given, in order, one with each of ``colors``.
        public var colorSchemes: [PaneColorScheme] {
            state.withLock { $0.colorSchemes }
        }

        /// The session each cell's session link names.
        public var links: [CellPoint: RemoteSession] {
            get { state.withLock { $0.links } }
            set { state.withLock { $0.links = newValue } }
        }

        /// The seqs its frames were asked after, in order.
        public var asked: [UInt64] {
            state.withLock { $0.asked }
        }

        /// The input it took, in order.
        public var inputs: [FakeInput] {
            state.withLock { $0.inputs }
        }

        /// What a chat action answers.
        public var outcome: AgentInputOutcome {
            get { state.withLock { $0.outcome } }
            set { state.withLock { $0.outcome = newValue } }
        }

        /// What a chat action throws instead, when set (a refusal, say).
        public var actionError: PaneInputError? {
            get { state.withLock { $0.actionError } }
            set { state.withLock { $0.actionError = newValue } }
        }

        /// What ``approvalLabels()`` answers.
        public var labels: [String] {
            get { state.withLock { $0.labels } }
            set { state.withLock { $0.labels = newValue } }
        }

        /// A gate the next chat action waits at once taken, until the test opens it (an action on its way).
        public var gate: FakeGate<Void>? {
            get { state.withLock { $0.gate } }
            set { state.withLock { $0.gate = newValue } }
        }

        /// Runs with each chat action taken, before it answers: what the agent does with it.
        public var onAction: (@Sendable (FakeAction) async -> Void)? {
            get { state.withLock { $0.onAction } }
            set { state.withLock { $0.onAction = newValue } }
        }

        /// The chat actions taken, in order.
        public var actions: [FakeAction] {
            state.withLock { $0.actions }
        }

        /// A pane named `paneId` whose frames `frames` packs.
        public init(paneId: String = "pane", frames: Frames? = nil) {
            self.paneId = paneId
            state = Mutex(State(frames: frames))
        }

        /// Its id.
        public func id() -> String {
            paneId
        }

        /// The last grid it was given, or an empty one.
        public func size() -> PaneSize {
            state.withLock { $0.sizes.last } ?? PaneSize(cols: 0, rows: 0, cellWidth: 0, cellHeight: 0)
        }

        /// Keeps `size`, and wakes the view.
        public func resize(size: PaneSize) {
            state.withLock { $0.sizes.append(size) }
            wake()
        }

        /// Keeps `colors`, and wakes the view.
        public func setColors(colors: PaneColors, scheme: PaneColorScheme) {
            state.withLock { state in
                state.colors.append(colors)
                state.colorSchemes.append(scheme)
            }
            wake()
        }

        // swiftlint:disable discouraged_optional_boolean - PaneClient's
        /// Keeps the cursor, and wakes the view; as the terminal does, it takes no `blink` as Ghostty's: it blinks.
        public func setCursor(style: String?, blink: Bool?) {
            state.withLock { $0.cursors.append(FakePaneCursor(style: style, blinks: blink ?? true)) }
            wake()
        }
        // swiftlint:enable discouraged_optional_boolean

        /// The session ``links`` holds for `point`.
        public func sessionLink(at point: CellPoint) throws -> RemoteSession? {
            let read: RemoteSession?? = state.withLock { state in
                state.frames == nil ? nil : .some(state.links[point])
            }
            guard let read else {
                throw PaneInputError.Closed
            }
            return read
        }

        /// What ``frames`` packs for `sinceSeq`.
        public func frame(sinceSeq: UInt64) throws(PaneInputError) -> Data {
            let packer = state.withLock { state in
                state.asked.append(sinceSeq)
                return state.frames
            }
            guard let packer else {
                throw PaneInputError.Closed
            }
            return packer(sinceSeq)
        }

        /// What ``images`` answers for the image `id` of `generation`.
        public func image(id: UInt32, generation: UInt64) -> PaneImage? {
            let key = FakeImageKey(id: id, generation: generation)
            let answer = state.withLock { state in
                state.imagesAsked.append(key)
                return state.images
            }
            return answer?(key)
        }

        /// Takes the key: sent.
        public func key(key: PaneKey) throws(PaneInputError) -> Bool {
            try take(.key(key))
            return true
        }

        /// Takes the text: sent unless empty.
        public func typeText(text: String) throws(PaneInputError) -> Bool {
            try take(.typed(text))
            return !text.isEmpty
        }

        /// Takes the pointer event: reported while the program tracks the mouse.
        public func mouse(mouse: PaneMouse) throws(PaneInputError) -> Bool {
            try take(.mouse(mouse))
            return tracking
        }

        /// Whether the program tracks the mouse: ``tracking``.
        public func mouseTracking() -> Bool {
            tracking
        }

        /// Whether the program asked for shift with the mouse: ``shiftCapture``.
        public func mouseShiftCapture() -> Bool {
            shiftCapture
        }

        /// Takes the wheel turn: it goes where ``wheelOutcome`` says.
        public func wheel(wheel: PaneWheel) throws(PaneInputError) -> PaneWheelOutcome {
            try take(.wheel(wheel))
            return wheelOutcome
        }

        /// Takes the paste: empty text writes nothing, and a line break is refused unless allowed.
        public func paste(text: String, allowUnsafe: Bool) throws(PaneInputError) -> PaneSendOutcome {
            try take(.paste(text: text, allowUnsafe: allowUnsafe))
            if text.isEmpty {
                return .empty
            }
            let breaks = text.unicodeScalars.contains { $0 == "\n" || $0 == "\r" }
            return !allowUnsafe && breaks ? .unsafe : .written
        }

        /// Takes the focus change: no program asked to hear of it.
        public func focus(focused: Bool) throws(PaneInputError) -> Bool {
            try take(.focus(focused))
            return false
        }

        /// Takes the selection, and wakes the view.
        public func select(start: CellPoint, end: CellPoint, rectangle: Bool) throws(PaneInputError) {
            try selected(.select(start: start, end: end, rectangle: rectangle))
        }

        /// Takes the selection, and wakes the view: a word was there.
        public func selectWord(at point: CellPoint) throws(PaneInputError) -> Bool {
            try selected(.selectWord(point))
            return true
        }

        /// Takes the selection, and wakes the view: a line was there.
        public func selectLine(at point: CellPoint) throws(PaneInputError) -> Bool {
            try selected(.selectLine(point))
            return true
        }

        /// Takes the selection, and wakes the view: the screen was not blank.
        public func selectAll() throws(PaneInputError) -> Bool {
            try selected(.selectAll)
            return true
        }

        /// Takes the selection's end, and wakes the view.
        public func clearSelection() throws(PaneInputError) {
            try selected(.clearSelection)
        }

        /// ``selection``.
        public func selectionText() -> String? {
            selection
        }

        /// Takes the prompt: ``outcome``.
        public func sendPrompt(text: String) async throws -> AgentInputOutcome {
            try await act(.prompt(text))
        }

        /// Takes the Stop: ``outcome``.
        public func interrupt() async throws -> AgentInputOutcome {
            try await act(.interrupt)
        }

        /// Takes the approval's answer: ``outcome``.
        public func answerApproval(approval: ChatApproval, label: String) async throws -> AgentInputOutcome {
            try await act(.approval(approval, label: label))
        }

        /// Takes the question's answers: ``outcome``.
        public func answerQuestion(
            question: ChatQuestion,
            answers: [QuestionAnswer]
        ) async throws -> AgentInputOutcome {
            try await act(.question(question, answers: answers))
        }

        /// ``labels``.
        public func approvalLabels() throws -> [String] {
            let read = state.withLock { state in state.frames == nil ? nil : state.labels }
            guard let read else {
                throw PaneInputError.Closed
            }
            return read
        }

        private func act(_ action: FakeAction) async throws -> AgentInputOutcome {
            typealias Taken = (FakeGate<Void>?, (@Sendable (FakeAction) async -> Void)?, AgentInputOutcome)
            let taken: Result<Taken, PaneInputError> = state.withLock { state in
                guard state.frames != nil else {
                    return .failure(.Closed)
                }
                if let error = state.actionError {
                    return .failure(error)
                }
                state.actions.append(action)
                defer { state.gate = nil }
                return .success((state.gate, state.onAction, state.outcome))
            }
            let (held, reply, answer) = try taken.get()
            await held?.wait()
            await reply?(action)
            return answer
        }

        private func take(_ input: FakeInput) throws(PaneInputError) {
            if let inputError {
                throw inputError
            }
            let (open, listener): (Bool, (@Sendable (FakeInput) -> Void)?) = state.withLock { state in
                guard state.frames != nil else {
                    return (false, nil)
                }
                state.inputs.append(input)
                return (true, state.onInput)
            }
            guard open else {
                throw PaneInputError.Closed
            }
            listener?(input)
        }

        private func selected(_ input: FakeInput) throws(PaneInputError) {
            try take(input)
            wake()
        }

        private func wake() {
            state.withLock { $0.onWake }?()
        }

        deinit {
            // nothing to release
        }
    }
#endif
