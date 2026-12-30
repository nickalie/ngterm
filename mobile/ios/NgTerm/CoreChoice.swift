import NgtermCore
import NgtermFeatures
import NgtermPlatform
import UIKit

#if DEBUG
    import NgtermCoreFakes
#endif

/// Which core the app runs on, and the graph over it.
///
/// The linked Rust core with the Keychain and Application Support, or, in a Debug build launched with
/// ``CoreChoice/fakeArgument`` (the UI tests), the fake one (``FakeWorld``).
internal struct CoreChoice {
    /// The launch argument that selects the fake core in a Debug build.
    internal static let fakeArgument = "-ngterm-fake-core"
    /// With the fake core, the launch argument that gives the app a key, so the first run is over.
    internal static let fakeKeyArgument = "-ngterm-fake-key"
    /// With the fake core, the launch argument that has two programs ask to read the clipboard at once.
    internal static let fakeClipboardReadArgument = "-ngterm-fake-clipboard-read"
    /// With ``fakeClipboardReadArgument``, the launch argument that marks what the clipboard holds sensitive.
    internal static let fakeClipboardSensitiveArgument = "-ngterm-fake-clipboard-sensitive"
    /// With the fake core, the launch argument that shows a terminal on a fake pane alone (``TerminalBench``), for the
    /// keyboard's UI tests.
    internal static let fakeTerminalArgument = "-ngterm-fake-terminal"
    /// With the fake core, the launch argument that saves a machine with a session of two panes
    /// (``FakeSessionWorld``).
    internal static let fakeSessionArgument = "-ngterm-fake-session"
    /// With the fake session, the launch argument that has its origin open a page over it, and lists a page session
    /// beside it (``FakePagesWorld``).
    internal static let fakePagesArgument = "-ngterm-fake-pages"
    /// With the fake session, the launch argument that has its origin ask a question as it is attached.
    internal static let fakeAskArgument = "-ngterm-fake-ask"
    /// With the fake session, the launch argument that has Claude Code run in its first pane (``FakeChatWorld``).
    internal static let fakeChatArgument = "-ngterm-fake-chat"
    /// With the fake session, the launch argument that lists a companion of it.
    internal static let fakeCompanionArgument = "-ngterm-fake-companion"
    /// With the fake session, the launch argument that has the program in its first pane print an image
    /// (``FakeImageWorld``).
    internal static let fakeImageArgument = "-ngterm-fake-image"
    /// With the fake core, the launch argument that saves a Mac running agterm with one session
    /// (``FakeAgtermWorld``).
    internal static let fakeAgtermArgument = "-ngterm-fake-agterm"
    /// With the fake core, the launch argument that saves a Mac whose agterm is not in Live sessions mode
    /// (``FakeAgtermWorld/seedNotLive(_:core:keyId:)``).
    internal static let fakeAgtermNotLiveArgument = "-ngterm-fake-agterm-not-live"
    /// With the fake session, the launch argument that drops its first pane's link, has its origin ask, and ends it on
    /// the origin, each on its cue (``FakeSessionWorld/script(_:cue:)``).
    internal static let fakeSessionEndArgument = "-ngterm-fake-session-end"
    /// With the fake session, the launch argument that has the first Duplicate fail.
    internal static let fakeDuplicateFailsArgument = "-ngterm-fake-duplicate-fails"
    /// With the fake core, the launch argument that holds each Duplicate a while once it is under way.
    internal static let fakeDuplicateSlowArgument = "-ngterm-fake-duplicate-slow"
    /// With the fake core, the launch argument that holds every listing of sessions until the test's cue.
    internal static let fakeListingHeldArgument = "-ngterm-fake-listing-held"
    /// With the fake core, the launch argument that leaves the question about notifying to be asked.
    internal static let fakeNotificationQuestionArgument = "-ngterm-fake-notification-question"
    /// With the fake core, the launch argument that saves a Mac running agterm beside ngterm, a session of each
    /// (``FakeAgtermWorld/seedBeside(_:core:keyId:)``).
    internal static let fakeAgtermBesideArgument = "-ngterm-fake-agterm-beside"
    /// With the fake core, the launch argument that saves a headless machine whose catalog is refused
    /// (``FakeCatalogWorld``).
    internal static let fakeCatalogRefusedArgument = "-ngterm-fake-catalog-refused"
    /// With the fake core, the launch argument that saves a headless machine with an ended session whose server
    /// scratch runs (``FakeEndedScratchWorld``).
    internal static let fakeEndedScratchArgument = "-ngterm-fake-ended-scratch"
    /// With the fake core, the launch argument that puts a pairing code on the clipboard and scripts its pairing
    /// (``FakePairingWorld``).
    internal static let fakePairingArgument = "-ngterm-fake-pairing"
    /// With the fake pairing, the launch argument that has its machine ask the user to sign in after the host key.
    internal static let fakePairingSignInArgument = "-ngterm-fake-pairing-sign-in"
    /// With the fake core, the launch argument that saves a machine whose session holds a question
    /// (``FakeQuestionWorld``).
    internal static let fakeQuestionArgument = "-ngterm-fake-question"
    /// With the fake core, the launch argument whose next argument is the directory the diagnostic log and its
    /// shared files go to (`log/` and `export/` in it), for a UI test to read them; else the launch's own.
    internal static let fakeLogArgument = "-ngterm-fake-log"
    /// With the fake core, the launch argument that leaves the device without a passcode, so no key is exported.
    internal static let fakeNoPasscodeArgument = "-ngterm-fake-no-passcode"
    /// With the fake core, the launch argument that has the owner's first check fail, so Try again can be tested.
    internal static let fakeAuthFailsOnceArgument = "-ngterm-fake-auth-fails-once"
    /// With the fake core, the launch argument that has the sessions' keyboards take no hardware keyboard as attached,
    /// whatever the simulator's (the Mac's) does.
    internal static let fakeNoHardwareKeyboardArgument = "-ngterm-fake-no-hardware-keyboard"
    /// With the fake core, the launch argument whose next one names the file an exported key is offered under, so a
    /// test saves a file of its own run.
    internal static let fakeExportNameArgument = "-ngterm-fake-export-name"

    // the public key's comment, which shows in a machine's authorized_keys: whose key it is ("ngterm@iPhone")
    @MainActor private static var keyComment: String {
        let device = UIDevice.current.model.filter { $0.isLetter || $0.isNumber || "._-".contains($0) }
        return "ngterm@\(device.isEmpty ? "ios" : device)"
    }

    /// The version of the chosen core.
    internal let version: String
    /// What the app's screens work with.
    internal let graph: AppGraph

    @MainActor
    internal init(arguments: [String]) {
        #if DEBUG
            if arguments.contains(Self.fakeArgument) {
                version = FakeCoreInfo.version
                graph = FakeWorld.graph(arguments: arguments)
                return
            }
        #endif
        version = CoreInfo.version
        graph = Self.liveGraph()
    }

    @MainActor
    private static func liveGraph() -> AppGraph {
        // opened before the core, so the core's first lines are in it
        let log = AppLogs.open(in: .applicationSupportDirectory.appending(path: "logs", directoryHint: .isDirectory))
        let pins = KeychainHostKeys()
        let vault = LockedKeys(KeychainKeyVault())
        let core: LiveMobileCore
        do {
            core = try LiveMobileCore(vault: vault, hosts: pins)
        } catch {
            // the core's actor thread could not start: there is nothing the app can do without it
            fatalError("the mobile core could not start: \(error)")
        }
        return AppGraph(
            machines: MachineStore(),
            settings: SettingsStore(),
            keys: AppKeys(store: KeyStore(), vault: KeychainKeyVault(), maker: CoreKeyMaker(), comment: keyComment),
            pins: pins,
            stores: GraphStores(),
            core: core,
            refreshCore: {
                // a refresh's own core: the app's keeps what it holds, or what a suspend set aside
                try LiveMobileCore(vault: KeychainKeyVault(), hosts: pins)
            },
            log: log,
            logExports: .temporaryDirectory.appending(path: "logs-export", directoryHint: .isDirectory),
            lockedKeys: vault
        )
    }
}
