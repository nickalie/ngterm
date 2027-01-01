package com.nickalie.ngterm.android

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.test.core.app.ApplicationProvider
import com.nickalie.ngterm.android.data.AppKey
import com.nickalie.ngterm.android.data.AppKeys
import com.nickalie.ngterm.android.data.Asks
import com.nickalie.ngterm.android.data.ClipboardReads
import com.nickalie.ngterm.android.data.ClipboardTrust
import com.nickalie.ngterm.android.data.Connections
import com.nickalie.ngterm.android.data.Diagnostics
import com.nickalie.ngterm.android.data.KeyMaker
import com.nickalie.ngterm.android.data.LiveSessions
import com.nickalie.ngterm.android.data.MachineStore
import com.nickalie.ngterm.android.data.MemoryClipboard
import com.nickalie.ngterm.android.data.NotificationPrefs
import com.nickalie.ngterm.android.data.OpenRequests
import com.nickalie.ngterm.android.data.Pages
import com.nickalie.ngterm.android.data.PassphraseRule
import com.nickalie.ngterm.android.data.Picks
import com.nickalie.ngterm.android.data.Questions
import com.nickalie.ngterm.android.data.SessionChatViews
import com.nickalie.ngterm.android.data.SessionList
import com.nickalie.ngterm.android.data.SettingsStore
import com.nickalie.ngterm.android.data.StoredMachine
import com.nickalie.ngterm.android.platform.KeyWrapper
import com.nickalie.ngterm.android.platform.KeystoreKeyVault
import com.nickalie.ngterm.android.platform.PinnedHostKeys
import com.nickalie.ngterm.android.ui.chat.PaneChats
import com.nickalie.ngterm.android.ui.session.SessionPanes
import com.nickalie.ngterm.android.ui.theme.shownStatusWord
import com.nickalie.ngterm.android.update.AppUpdates
import com.nickalie.ngterm.core.fake.FakeAppLog
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakeClipboardReadConsent
import com.nickalie.ngterm.core.fake.fakePeerCapabilities
import com.nickalie.ngterm.core.ffi.ClipboardPart
import com.nickalie.ngterm.core.ffi.ClipboardWriteStatus
import com.nickalie.ngterm.core.ffi.ExportProtection
import com.nickalie.ngterm.core.ffi.HostKeyStore
import com.nickalie.ngterm.core.ffi.KeyException
import com.nickalie.ngterm.core.ffi.KeyPair
import com.nickalie.ngterm.core.ffi.PairingOffer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import java.io.File
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.coroutines.EmptyCoroutineContext

/** The public key line the fake key maker hands out: a made-up key, never a real one. */
const val FAKE_PUBLIC_KEY =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeKeyForScreenshotsOnlyNotARealKey0000000000 ngterm@pixel-9"

/** The fake key's fingerprint. */
const val FAKE_FINGERPRINT = "SHA256:q0Gm4d1Xb7pKc2yT9wVZ5eRj8sHnLfA3uMiO6tYvB1E"

/** The passphrase that opens [ENCRYPTED_FAKE_KEY]. */
const val FAKE_PASSPHRASE = "correct horse"

/** A "private key" the fake key maker reads as encrypted: text in a key's shape, holding nothing. */
const val ENCRYPTED_FAKE_KEY = "-----BEGIN OPENSSH PRIVATE KEY-----\nENCRYPTED fake\n-----END OPENSSH PRIVATE KEY-----"

/** A "private key" the fake key maker reads as plain. */
const val PLAIN_FAKE_KEY = "-----BEGIN OPENSSH PRIVATE KEY-----\nfake\n-----END OPENSSH PRIVATE KEY-----"

/** What the fake key maker's export of [stored] under [passphrase] reads: [stored] itself with none. */
fun fakeExport(
    stored: String,
    passphrase: String?,
): String =
    if (passphrase == null) {
        stored
    } else {
        "-----BEGIN OPENSSH PRIVATE KEY-----\nENCRYPTED $stored under $passphrase\n-----END OPENSSH PRIVATE KEY-----"
    }

/**
 * The core's rule for an export's passphrase, faked: [short] says which ones are too short, by default those under
 * [minimum] UTF-16 units, which is never how the core counts.
 */
class FakePassphraseRule(
    override val minimum: Int = 8,
    private val short: (String) -> Boolean = { it.length < minimum },
) : PassphraseRule {
    override fun tooShort(passphrase: String): Boolean = short(passphrase)
}

/**
 * The core's key functions, faked: [generate] hands out [FAKE_PUBLIC_KEY]; [import] takes text starting with
 * `-----BEGIN`, wants [FAKE_PASSPHRASE] when it says ENCRYPTED, and refuses anything else as the core would;
 * [export] hands out [fakeExport] of what it is given.
 */
class FakeKeyMaker : KeyMaker {
    override val exportRule: PassphraseRule = FakePassphraseRule()

    var generated = 0
        private set

    /** What [import] was last handed, as text (the screen's bytes are wiped once read). */
    var lastImported: String? = null
        private set

    /** When set, [import] waits for it to open first, as a slow passphrase derivation would. */
    @Volatile var importGate: java.util.concurrent.CountDownLatch? = null

    /** The stored keys [export] was handed, as it was handed them: wiped by the app once it returns. */
    val exportedFrom = mutableListOf<ByteArray>()

    /** The files [export] returned, as the app left them: wiped once handed over, or when nobody takes them. */
    val exports = mutableListOf<ByteArray>()

    /** When set, [export] throws it. */
    var exportFailure: KeyException? = null

    /** When set, [export] waits for it to open first, as the passphrase derivation takes its time. */
    @Volatile var exportGate: java.util.concurrent.CountDownLatch? = null

    override fun export(
        privateKey: ByteArray,
        protection: ExportProtection,
    ): ByteArray {
        exportGate?.await()
        exportedFrom += privateKey
        exportFailure?.let { throw it }
        val passphrase = (protection as? ExportProtection.Passphrase)?.passphrase
        return fakeExport(String(privateKey), passphrase).toByteArray().also { exports += it }
    }

    override fun generate(comment: String): KeyPair {
        generated += 1
        return KeyPair("fake private key $generated".toByteArray(), FAKE_PUBLIC_KEY, FAKE_FINGERPRINT)
    }

    override fun import(
        privateKey: ByteArray,
        passphrase: String?,
    ): KeyPair {
        importGate?.await()
        val text = String(privateKey)
        lastImported = text
        if (!text.startsWith("-----BEGIN")) throw KeyException.Invalid("unknown key format")
        if ("ENCRYPTED" in text) {
            if (passphrase == null) throw KeyException.PassphraseRequired()
            if (passphrase != FAKE_PASSPHRASE) throw KeyException.WrongPassphrase()
        }
        return KeyPair(privateKey.copyOf(), FAKE_PUBLIC_KEY.replace("ngterm@pixel-9", "imported"), FAKE_FINGERPRINT)
    }
}

/** AES-GCM under a software key: the Keystore's wrapping, for the JVM. */
class SoftwareWrapper : KeyWrapper {
    private val key: SecretKey = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()

    override fun wrap(plain: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        return cipher.iv + cipher.doFinal(plain)
    }

    override fun unwrap(sealed: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, sealed, 0, 12))
        return cipher.doFinal(sealed, 12, sealed.size - 12)
    }
}

/** A Preferences DataStore in [dir]/[name]. */
fun testStore(
    dir: File,
    name: String,
): DataStore<Preferences> = PreferenceDataStoreFactory.create { File(dir, "$name.preferences_pb") }

/**
 * [hosts] as the real core uses them, on a thread of its own: a call on the thread that made this (a UI test's main
 * thread) fails at once. There it would block for good when a collector on the main thread is in the store's first
 * read, whose lock is let go only back on that thread.
 */
private class OffThreadHostKeys(
    private val hosts: HostKeyStore,
) : HostKeyStore {
    private val owner = Thread.currentThread()

    private fun checkThread() =
        check(Thread.currentThread() !== owner) {
            "the core's host keys are called off this thread"
        }

    override fun pinned(machineId: String): String? {
        checkThread()
        return hosts.pinned(machineId)
    }

    override fun pin(
        machineId: String,
        fingerprint: String,
    ) {
        checkThread()
        hosts.pin(machineId, fingerprint)
    }
}

/**
 * The app's graph over fakes in [dir]: the [core] a [FakeMobileCore] pinning through the real [PinnedHostKeys], the
 * stores real DataStores, the vault sealing with a [SoftwareWrapper], the clock [now], the network [online] and the
 * clipboard's text [clipboard] set by the test. [scope] runs the connections' calls (the main thread's in UI tests);
 * [close] stops it. What a machine's app offers is [fakePeerCapabilities] (the native `peer_capabilities` isn't
 * loaded either). The chats rank their `/` menus with [rankCommands] (the native `filter_commands` isn't loaded).
 * Its [AppGraph.updates] are the test's [updates], none by default.
 */
class TestGraph(
    dir: File,
    private val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate),
    permissionAsked: Boolean = true,
    updates: AppUpdates? = null,
) {
    val online = MutableStateFlow(true)
    var now = 1_000_000L
    val maker = FakeKeyMaker()
    val vault = KeystoreKeyVault(File(dir, "keys"), SoftwareWrapper())
    val pins = PinnedHostKeys(testStore(dir, "pins"))
    lateinit var core: FakeMobileCore
        private set
    val connections =
        Connections(scope, { now }, ::fakePeerCapabilities) { sink ->
            FakeMobileCore(sink, OffThreadHostKeys(pins), Dispatchers.IO).also { core = it }
        }

    /** The device's clipboard, as the clipboard reads see it. */
    val deviceClipboard = MemoryClipboard()

    /** The text the device's clipboard holds (`null`: nothing). */
    var clipboard: String?
        get() = deviceClipboard.text
        set(value) {
            deviceClipboard.text = value
        }
    val trust = ClipboardTrust(testStore(dir, "clipboard"))
    val clipboardReads =
        ClipboardReads(scope, connections, trust, deviceClipboard, Dispatchers.IO, ::fakeClipboardReadConsent)

    /** What programs wrote to the device's clipboard, oldest first (no parts: cleared). */
    val clipboardWrites: MutableList<List<ClipboardPart>> = java.util.Collections.synchronizedList(mutableListOf())
    val live =
        LiveSessions(scope, connections) {
            clipboardWrites += it
            ClipboardWriteStatus.DONE
        }

    // the panes' frames are read on the main thread, where the UI tests' clock drives them
    val settings = SettingsStore(testStore(dir, "settings"))

    /** The sessions' own chat views, in a directory of their own ([sessionViewsDir]) a test can make unwritable. */
    val sessionViewsDir = File(dir, "session_chat_views").apply { mkdirs() }
    val sessionViews = SessionChatViews(testStore(sessionViewsDir, "session_chat_views"), settings.settings)
    val panes = SessionPanes(scope, connections, live, EmptyCoroutineContext, settings.settings)

    /** The queries the chats' `/` menus ranked the catalog for, oldest first. */
    val filtered: MutableList<String> = java.util.Collections.synchronizedList(mutableListOf())
    val chats =
        PaneChats(scope, connections, live, panes.shown, sessionViews) { query, items ->
            filtered += query
            rankCommands(query, items)
        }
    val asks = Asks(scope, connections)

    /** The device's clock, in epoch milliseconds: what a question's deadline and the recent sessions count by. */
    var wallClock = 1_800_000_000_000L
    val questions = Questions(scope, connections) { wallClock }
    val picks = Picks(scope, connections, ::rankPicks)

    /** What draws the pages, by page id: a [FakeBrowser] for each. */
    val browsers = FakeBrowsers()
    val pages = Pages(scope, connections, browsers).also { it.showPages() }

    // the notification permission counts as asked unless the test is about its question
    val notificationPrefs =
        NotificationPrefs(testStore(dir, "notifications")).also {
            if (permissionAsked) runBlocking { it.markPermissionAsked() }
        }
    val opens = OpenRequests()

    /**
     * The session lists' search (the core's, in Kotlin: [showSessions]) over the app's own status words, and the
     * collapsed sessions.
     */
    val sessionList =
        SessionList(
            testStore(dir, "collapsed_sessions"),
            { status -> shownStatusWord(status, ApplicationProvider.getApplicationContext<Context>()::getString) },
            ::showSessions,
            ::keepSessionsCollapsed,
            ::waitingOn,
            { wallClock },
        )

    /** The diagnostic log, in memory: the app's own lines go to it too while this graph is the newest. */
    val logs = FakeAppLog().also { Diagnostics.log = it }

    /** The texts that read as pairing codes, with what each offers. */
    val codes: MutableMap<String, PairingOffer> = mutableMapOf()
    val graph =
        AppGraph(
            machines = MachineStore(testStore(dir, "machines")),
            keys = AppKeys(testStore(dir, "keys"), vault, maker, "ngterm@test"),
            pins = pins,
            connections = connections,
            clipboardReads = clipboardReads,
            panes = panes,
            pages = pages,
            chats = chats,
            asks = asks,
            questions = questions,
            picks = picks,
            notificationPrefs = notificationPrefs,
            settings = settings,
            opens = opens,
            online = online,
            logs = logs,
            sessionList = sessionList,
            updates = updates,
            readCode = codes::get,
            phoneName = "Pixel-9",
        )

    /** Makes the app's first key, as the first run would. */
    fun seedKey(): AppKey = runBlocking { graph.keys.generate() }

    /** Adds [machine] to the store. */
    fun seedMachine(machine: StoredMachine) = runBlocking { graph.machines.save(machine) }

    fun close() = scope.cancel()
}

/** A machine for tests, signing in with [keyId]. */
fun testMachine(
    id: String = "m1",
    label: String = "build-01",
    host: String = "build-01.lan",
    keyId: String = "k1",
) = StoredMachine(id = id, label = label, host = host, port = 22, user = "nick", keyId = keyId)
