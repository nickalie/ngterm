import NgtermCore
import NgtermCoreFakes
import NgtermTerminal
import SwiftUI
import Testing
import UIKit

@testable import NgtermFeatures

/// Text written whole for a pane's terminal, as mobile/android's `ComposeSheetTest` has it.
@MainActor
@Suite("compose text", .timeLimit(.minutes(1)))
internal struct ComposeTests {
    // api open with its two panes shown, and its view's model
    private static func open(_ world: SessionWorld) async throws -> SessionModel {
        try await world.attach()
        await world.stream(SessionWorld.split("vertical"))
        await world.show("P1", "P2")
        return SessionModel(
            graph: world.graph,
            key: SessionWorld.key,
            keyboard: TerminalKeyboard(hardware: HardwareKeyboard(fixed: false))
        )
    }

    private static func pane(_ paneId: String, of world: SessionWorld) throws -> FakePane {
        try #require(world.graph.panes.shown[SessionWorld.pane(paneId)]?.client as? FakePane)
    }

    private static func pastes(_ pane: FakePane) -> [FakeInput] {
        pane.inputs.filter { input in
            if case .paste = input {
                return true
            }
            return false
        }
    }

    @Test("Insert pastes the text into its pane with no Enter, closes the sheet and lets go of a Ctrl armed once")
    internal func insert() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        #expect(model.menu(hasWindows: false).first == .compose)
        model.keyboard.toggle(.control)
        model.compose()
        let composer = try #require(model.composer)
        #expect(model.name == "api")
        #expect(model.composeBlock == nil)
        composer.write("git status")
        model.insertDraft(allowUnsafe: false)
        #expect(Self.pastes(try Self.pane("P1", of: world)) == [.paste(text: "git status", allowUnsafe: false)])
        #expect(model.composer == nil)
        #expect(model.keyboard.control == .off)
        model.compose()
        #expect(model.composer?.text.isEmpty == true, "what went is no draft any more")
    }

    @Test("text that could run a command waits for the user's yes, and a no leaves it a draft")
    internal func unsafe() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        model.compose()
        let composer = try #require(model.composer)
        composer.write("make\nmake install")
        model.insertDraft(allowUnsafe: false)
        #expect(composer.isConfirming)
        composer.refuse()
        #expect(!composer.isConfirming)
        #expect(composer.text == "make\nmake install")
        model.insertDraft(allowUnsafe: false)
        model.select("P2")
        model.insertDraft(allowUnsafe: true)
        #expect(!composer.isConfirming, "the pane changed while the user was asked")
        #expect(composer.text == "make\nmake install")
        #expect(!Self.pastes(try Self.pane("P1", of: world)).contains(.paste(text: composer.text, allowUnsafe: true)))
        model.select("P1")
        model.insertDraft(allowUnsafe: true)
        let last = Self.pastes(try Self.pane("P1", of: world)).last
        #expect(last == .paste(text: "make\nmake install", allowUnsafe: true))
        #expect(model.composer == nil)
    }

    @Test("a draft goes only into the pane it was written for, while the user may type there")
    internal func blocks() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        model.compose()
        model.composer?.write("ls")
        model.select("P2")
        #expect(model.composeBlock == .otherPane)
        model.select("P1")
        await world.emit(.paneLead(pane: SessionWorld.pane("P1"), role: .follower, covered: true))
        #expect(model.composeBlock == .paused)
        model.insertDraft(allowUnsafe: false)
        #expect(Self.pastes(try Self.pane("P1", of: world)).isEmpty)
        #expect(model.composer?.text == "ls")
        await world.emit(.paneLead(pane: SessionWorld.pane("P1"), role: .leader, covered: false))
        #expect(model.composeBlock == nil, "the pane takes typing again")
        model.insertDraft(allowUnsafe: false)
        #expect(model.composer == nil)
    }

    @Test("a draft whose pane turned to its chat says so until its terminal shows again, or that the program is over")
    internal func chat() async throws {
        let world = ChatWorld()
        defer { world.remove() }
        try await world.open()
        let model = SessionModel(graph: world.graph, key: SessionWorld.key)
        #expect(!model.canCompose)
        model.pick("P1", .terminal)
        model.compose()
        model.composer?.write("ls")
        #expect(model.composeBlock == nil)
        await world.announce("c2")
        await Wait.until { model.view(of: "P1") == .chat }
        #expect(model.composeBlock == .chat)
        model.insertDraft(allowUnsafe: false)
        #expect(Self.pastes(try Self.pane("P1", of: world.world)).isEmpty)
        #expect(model.composer?.text == "ls")
        await world.world.emit(.paneEnded(pane: ChatWorld.pane, end: .exited(code: 1, signal: nil)))
        #expect(model.composeBlock == .closed)
        await world.world.emit(.paneAttached(pane: ChatWorld.pane))
        model.pick("P1", .terminal)
        #expect(model.composeBlock == nil)
        #expect(model.composer?.text == "ls")
    }

    @Test("a draft whose pane couldn't be shown doesn't say that its chat shows, until the pane is shown")
    internal func failedShow() async throws {
        let world = ChatWorld()
        defer { world.remove() }
        try await world.world.attach()
        await world.world.stream(SessionWorld.split("vertical"))
        world.core.failNext("showPane", with: .Remote(reason: "the pane is busy"))
        world.graph.panes.show(ChatWorld.pane, size: SessionWorld.size)
        await Wait.until { world.graph.panes.failures[ChatWorld.pane] != nil }
        let model = SessionModel(graph: world.graph, key: SessionWorld.key)
        model.compose()
        model.composer?.write("ls")
        #expect(model.composeBlock == .paused)
        await world.announce("c1")
        await Wait.until { model.view(of: "P1") == .chat }
        #expect(model.composeBlock == .paused, "the failed show covers the chat")
        await world.world.show("P1")
        #expect(model.composeBlock == .chat)
        #expect(model.composer?.text == "ls")
    }

    @Test("a draft whose pane closed says so, and keeps its text")
    internal func closed() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        model.compose()
        model.composer?.write("ls")
        let alone = SessionWorld.layout(["P2"], axis: nil, shown: true)
        await world.emit(.sessionLayout(machineId: "m1", sessionId: "s1", layout: alone))
        #expect(model.composeBlock == .closed)
        model.insertDraft(allowUnsafe: false)
        #expect(model.composer?.text == "ls")
    }

    @Test("a draft whose pane's program is over says that the pane closed, until the pane attaches again")
    internal func over() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        let pane = SessionWorld.pane("P1")
        model.compose()
        model.composer?.write("ls")
        await world.emit(.paneEnded(pane: pane, end: .exited(code: 1, signal: nil)))
        #expect(model.composeBlock == .closed)
        await world.emit(.paneAttached(pane: pane))
        #expect(model.composeBlock == nil)
        await world.emit(.paneNotice(pane: pane, notice: .ended))
        #expect(model.composeBlock == .closed)
        await world.emit(.paneNotice(pane: pane, notice: .reconnecting(reason: "the link dropped")))
        #expect(model.composeBlock == .paused, "the link dropped: the pane may come back")
        #expect(model.composer?.text == "ls")
    }

    @Test("a session its machine removed for good keeps the open sheet and its text, and closes once the sheet does")
    internal func removed() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        model.compose()
        model.composer?.write("ls")
        world.core.sessions["m1"] = []
        await world.emit(
            .paneEnded(pane: SessionWorld.pane("P1"), end: .exited(code: 1, signal: nil)),
            .sessionEnded(machineId: "m1", sessionId: "s1")
        )
        #expect(model.state == .gone(name: "api", machine: "build-01"))
        #expect(model.composeBlock == .closed)
        #expect(model.name == "api")
        #expect(model.composer?.text == "ls")
        model.closeCompose()
        #expect(model.state == nil, "the view closes with no word")
    }

    @Test("a program that doesn't read its input leaves the text, and the next edit clears what the sheet said")
    internal func busy() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        let pane = try Self.pane("P1", of: world)
        model.compose()
        model.composer?.write("ls")
        pane.inputError = .Backpressure
        model.insertDraft(allowUnsafe: false)
        #expect(model.composer?.refusal == .busy)
        #expect(model.composeBlock == nil, "it may be tried again")
        model.composer?.write("ls -la")
        #expect(model.composer?.refusal == nil)
        pane.inputError = .Closed
        model.insertDraft(allowUnsafe: false)
        #expect(model.composer?.refusal == .paused)
        #expect(model.composer?.text == "ls -la")
    }

    @Test("closing the sheet keeps the draft for its pane, in any view of the session; Cancel gives it up")
    internal func drafts() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let model = try await Self.open(world)
        model.compose()
        model.composer?.write("first")
        model.closeCompose()
        model.select("P2")
        model.compose()
        #expect(model.composer?.text.isEmpty == true)
        model.closeCompose()
        model.select("P1")
        let again = SessionModel(graph: world.graph, key: SessionWorld.key)
        again.compose()
        #expect(again.composer?.text == "first")
        again.cancelCompose()
        #expect(again.composer == nil)
        #expect(world.graph.drafts.text(for: SessionWorld.pane("P1")).isEmpty)
    }

    @Test("the text area takes what was typed as it is, of any length")
    internal func editor() {
        let drafts = ComposeDrafts()
        let composer = Composer(pane: SessionWorld.pane("P1"), drafts: drafts)
        composer.write("ls")
        let coordinator = ComposeEditor.Coordinator(
            text: Binding {
                composer.text
            } set: { typed in
                composer.write(typed)
            }
        )
        let view = ComposeTextView()
        #expect(view.smartQuotesType == .no && view.smartDashesType == .no && view.smartInsertDeleteType == .no)
        #expect(view.autocorrectionType == .no && view.autocapitalizationType == .none)
        #expect(view.accessibilityLabel == "Your text")
        view.text = "ls \"--all\""
        coordinator.textViewDidChange(view)
        #expect(composer.text == "ls \"--all\"")
        let long = String(repeating: "x", count: 100_000)
        view.text = long
        coordinator.textViewDidChange(view)
        #expect(composer.text == long)
    }
}
