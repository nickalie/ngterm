package com.nickalie.ngterm.android.ui.pairing

import android.Manifest
import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.pm.PackageManager
import android.provider.Settings
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import androidx.core.app.ActivityOptionsCompat
import com.nickalie.ngterm.android.TestGraph
import com.nickalie.ngterm.android.awaitDescription
import com.nickalie.ngterm.android.awaitStore
import com.nickalie.ngterm.android.awaitText
import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.android.ui.machines.MachinesRoute
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.AGTERM_CODE_NOTE
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PairingOffer
import com.nickalie.ngterm.core.ffi.PairingOutcome
import com.nickalie.ngterm.core.ffi.PairingRequest
import com.nickalie.ngterm.core.ffi.PairingStep
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.File

private const val CODE = "ngterm://host?a-made-up-code"
private const val NOT_A_CODE = "That is not an ngterm pairing code. Use the code from Add Phone on the machine."
private const val HOST_KEY = "SHA256:q0Gm4d1Xb7pKc2yT9wVZ5eRj8sHnLfA3uMiO6tYvB1E"
private const val AGTERM_CODE = "agterm://host?h=studio.lan&u=nick&fp=$HOST_KEY&c=1"
private const val OTHER_AGTERM_CODE = "agterm://host?h=laptop.lan&u=nick&fp=$HOST_KEY"

/** Pairing from the page to the saved machine, over real stores and the fake core. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h1400dp")
class PairingRouteTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val dir = TemporaryFolder()

    private lateinit var test: TestGraph
    private var closed = false
    private var manual = false
    private var opened: String? = null

    // what the scan sees, and what the user answers about the camera
    private var picture = CODE
    private var permit = true

    // holds the pairing under way until [release]
    private val gate = CompletableDeferred<Unit>()

    @Before
    fun setUp() {
        start(dir.root)
        camera(present = true)
    }

    private fun start(files: File) {
        test = TestGraph(files)
        test.seedKey()
        test.codes[CODE] = PairingOffer("build-01.lan", 2222u, "nick", listOf(HOST_KEY), confirms = true)
    }

    @After
    fun tearDown() = test.close()

    private val application get() = compose.activity.application as Application

    private fun camera(present: Boolean) =
        shadowOf(application.packageManager).setSystemFeature(PackageManager.FEATURE_CAMERA_ANY, present)

    private fun clip(text: String) {
        val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
        clipboard.setPrimaryClip(ClipData.newPlainText("", text))
    }

    // the system's permission question, answered by [permit]
    private val answers =
        object : ActivityResultRegistryOwner {
            override val activityResultRegistry =
                object : ActivityResultRegistry() {
                    override fun <I, O> onLaunch(
                        requestCode: Int,
                        contract: ActivityResultContract<I, O>,
                        input: I,
                        options: ActivityOptionsCompat?,
                    ) {
                        dispatchResult(requestCode, permit)
                    }
                }
        }

    private val secure: Boolean
        get() {
            compose.waitForIdle()
            return compose.activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0
        }

    private fun page(restoration: StateRestorationTester? = null) {
        val content: @Composable () -> Unit = {
            NgtermTheme {
                CompositionLocalProvider(LocalActivityResultRegistryOwner provides answers) {
                    PairingRoute(
                        graph = test.graph,
                        onClose = { closed = true },
                        onManual = { manual = true },
                        onOpen = { opened = it },
                        scanner = { onCode, onUnavailable, modifier ->
                            Row(modifier) {
                                TextButton(onClick = { onCode(picture) }) { Text("see a code") }
                                TextButton(onClick = onUnavailable) { Text("lose the camera") }
                            }
                        },
                    )
                }
            }
        }
        if (restoration == null) compose.setContent(content) else restoration.setContent(content)
        compose.awaitText("Pixel-9")
    }

    private fun tap(text: String) = compose.onNodeWithText(text).performScrollTo().performClick()

    private fun paste(text: String = CODE) {
        clip(text)
        tap("Paste the code")
    }

    private val isPolite = SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite)

    private fun noteNode() = compose.onNodeWithText(AGTERM_CODE_NOTE).fetchSemanticsNode().id

    private fun requests() =
        test.core.calls
            .filter { it.method == "pair" }
            .map { it.args.single() as PairingRequest }

    // a pairing held under way, as it waits for the machine
    private fun held(): PairingRequest {
        test.core.holds["pair"] = gate
        paste()
        compose.awaitText("Pairing with build-01.lan")
        compose.awaitStore { requests().isNotEmpty() }
        return requests().last()
    }

    private fun release(
        request: PairingRequest,
        outcome: PairingOutcome,
    ) {
        test.core.pairingOutcomes[request.machineId] = outcome
        gate.complete(Unit)
    }

    private fun PairingRequest.paired() =
        PairingOutcome.Paired(Machine(machineId, "build-01", "build-01.lan", 2222u, "nick", keyId, null))

    @Test
    fun aPastedCodePairsAndTheMachineIsSavedAndConnected() {
        page()
        compose.onNode(hasSetTextAction()).performTextReplacement("Nick's phone")
        test.core.holds["pair"] = gate
        paste("  $CODE\n")
        compose.awaitText("nick@build-01.lan:2222")
        compose.awaitStore { requests().isNotEmpty() }
        val request = requests().single()
        assertEquals(CODE, request.code)
        assertEquals("Nicksphone", request.deviceName)
        test.core.emit(MobileEvent.Pairing(request.machineId, PairingStep.WaitingForHost))
        compose.awaitText("Waiting for the machine")
        test.core.emit(MobileEvent.Pairing(request.machineId, PairingStep.Confirming("042917")))
        compose.awaitText("042 917")
        compose.onNodeWithContentDescription("Digits 0 4 2 9 1 7").assertExists()
        // nothing is saved before the core says that the machine accepts the key
        assertTrue(
            runBlocking {
                test.graph.machines.machines
                    .first()
            }.isEmpty(),
        )

        release(request, request.paired())
        compose.awaitText("Paired with build-01")
        val saved =
            runBlocking {
                test.graph.machines.machines
                    .first()
            }.single()
        assertEquals(request.machineId, saved.id)
        assertEquals("nick@build-01.lan:2222", saved.address)
        compose.awaitStore { saved.id in test.core.connected }
        assertEquals("Nicksphone", runBlocking { test.settings.settings.first() }.phoneName)
        tap("Show its sessions")
        assertEquals(saved.id, opened)
    }

    @Test
    fun theHostKeyOfAPairingWaitsForTheUser() {
        page()
        val request = held()
        test.core.emit(MobileEvent.HostKeyUnknown(request.machineId, HOST_KEY))
        compose.awaitText("Trust build-01.lan?")
        compose.onNodeWithText(HOST_KEY).assertExists()
        compose.onNodeWithText("The pairing code names this key.").assertExists()
        tap("Trust and connect")
        compose.awaitStore { test.core.calls.any { it.method == "answerHostKey" } }
        val answer = test.core.calls.single { it.method == "answerHostKey" }
        assertEquals(listOf(request.machineId, HOST_KEY, true), answer.args)
    }

    @Test
    fun aRetryKeepsTheMachinesIdAndAnotherCodeTakesANewOne() {
        page()
        val first = held()
        release(first, PairingOutcome.Unreachable("no route to host"))
        compose.awaitText(
            "build-01.lan couldn't be reached. No route to host. Check that both are on the same network.",
        )
        tap("Retry")
        compose.awaitStore { requests().size == 2 }
        assertEquals(first, requests().last())
        compose.awaitText("Not paired")
        tap("Use another code")
        paste()
        compose.awaitStore { requests().size == 3 }
        assertNotEquals(first.machineId, requests().last().machineId)
    }

    @Test
    fun cancelStopsThePairingAndTakesAnotherCode() {
        page()
        val request = held()
        tap("Cancel")
        compose.awaitText("Paste the code")
        assertTrue(test.core.calls.any { it.method == "cancelPairing" && it.args == listOf(request.machineId) })
    }

    @Test
    fun aPageClosedWhileItPairsCancelsThePairing() {
        compose.setContent { NgtermTheme { MachinesRoute(test.graph) } }
        compose.awaitText("Add machine")
        tap("Add machine")
        compose.awaitText("Pixel-9")
        val request = held()
        compose.onNodeWithContentDescription("Close").performClick()
        compose.awaitText("No machines yet")
        compose.awaitStore { test.core.calls.any { it.method == "cancelPairing" } }
        assertEquals(
            listOf(request.machineId),
            test.core.calls
                .last { it.method == "cancelPairing" }
                .args,
        )
    }

    @Test
    fun aCoreFailureReadsAsItsWords() {
        page()
        test.core.failNext("pair", MobileException.Remote("the key is gone"))
        paste()
        compose.awaitText("The pairing stopped. The key is gone.")
    }

    @Test
    fun aTextThatIsNoCodeSaysSoAndPairsNothing() {
        page()
        paste("https://example.com")
        compose.awaitText(NOT_A_CODE)
        compose.onNodeWithText(AGTERM_CODE_NOTE).assertDoesNotExist()
        assertTrue(requests().isEmpty())
    }

    @Test
    fun aPastedCodeOfAgtermIsNamedAndTheNextCodePairs() {
        page()
        paste(" $AGTERM_CODE\n")
        compose.awaitText(AGTERM_CODE_NOTE)
        compose.onNodeWithText(AGTERM_CODE_NOTE).assert(isPolite)
        compose.onNodeWithText(NOT_A_CODE).assertDoesNotExist()
        assertTrue(requests().isEmpty())
        tap("Enter the details by hand")
        assertTrue(manual)
        paste("https://example.com")
        compose.awaitText(NOT_A_CODE)
        compose.onNodeWithText(AGTERM_CODE_NOTE).assertDoesNotExist()
        paste(AGTERM_CODE)
        compose.awaitText(AGTERM_CODE_NOTE)
        assertEquals(CODE, held().code)
    }

    @Test
    fun aScannedCodeOfAgtermIsSaidOnceForEachCodeAndTheScanGoesOn() {
        page()
        tap("Scan the code")
        compose.awaitText("see a code")
        compose.onNodeWithText("Enter the details by hand").assertDoesNotExist()
        picture = AGTERM_CODE
        tap("see a code")
        compose.awaitText(AGTERM_CODE_NOTE)
        // TalkBack says a live region when its node is new or changes
        val said = noteNode()
        repeat(3) { tap("see a code") }
        compose.waitForIdle()
        assertEquals(said, noteNode())
        picture = OTHER_AGTERM_CODE
        tap("see a code")
        compose.awaitStore { noteNode() != said }
        compose.onNodeWithText(AGTERM_CODE_NOTE).assert(isPolite)
        tap("Enter the details by hand")
        assertTrue(manual)
        picture = CODE
        test.core.holds["pair"] = CompletableDeferred()
        tap("see a code")
        compose.awaitText("Pairing with build-01.lan")
    }

    @Test
    fun theNoteAboutAScannedCodeOfAgtermStaysWhenTheScanStops() {
        page()
        tap("Scan the code")
        picture = AGTERM_CODE
        compose.awaitText("see a code")
        tap("see a code")
        compose.awaitText(AGTERM_CODE_NOTE)
        tap("Stop scanning")
        compose.awaitText("Scan the code")
        compose.onNodeWithText(AGTERM_CODE_NOTE).assertExists()
    }

    @Test
    fun noCodeIsTakenWithoutAName() {
        page()
        compose.onNode(hasSetTextAction()).performTextReplacement(" ")
        compose.awaitText("Enter a name for the machine's list.")
        compose.onNodeWithText("Scan the code").assertIsNotEnabled()
        compose.onNodeWithText("Paste the code").assertIsNotEnabled()
    }

    @Test
    fun theKeyPickedIsTheOneTheMachineGets() {
        val other = test.seedKey()
        page()
        compose.awaitStore { compose.onAllNodes(isSelectable()).fetchSemanticsNodes().size == 2 }
        compose.onAllNodes(isSelectable())[1].performScrollTo().performClick()
        assertEquals(other.id, held().keyId)
    }

    @Test
    fun aScannedCodePairsAndTheCameraClosesAtOnce() {
        page()
        tap("Scan the code")
        compose.awaitText("see a code")
        picture = "https://example.com"
        tap("see a code")
        compose.awaitText(NOT_A_CODE)
        compose.onNodeWithText("Enter the details by hand").assertDoesNotExist()
        picture = CODE
        test.core.holds["pair"] = CompletableDeferred()
        tap("see a code")
        compose.awaitText("Pairing with build-01.lan")
        tap("Cancel")
        compose.awaitText("Scan the code")
    }

    @Test
    fun stoppingTheScanGoesBackToThePage() {
        page()
        tap("Scan the code")
        compose.awaitText("Point the camera at the code on the machine's screen.")
        tap("Stop scanning")
        tap("Scan the code")
        compose.runOnIdle { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.awaitText("Paste the code")
        assertFalse(closed)
    }

    @Test
    fun aRefusedCameraSaysHowToGoOn() {
        permit = false
        page()
        tap("Scan the code")
        compose.awaitText("ngterm may not use the camera. Allow it in the device's settings, or paste the code.")
        tap("Open settings")
        val intent = shadowOf(application).nextStartedActivity
        assertEquals(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, intent.action)
    }

    @Test
    fun aPermittedCameraScansWithNoQuestion() {
        permit = false
        shadowOf(application).grantPermissions(Manifest.permission.CAMERA)
        page()
        tap("Scan the code")
        compose.awaitText("see a code")
        tap("lose the camera")
        compose.awaitText("The camera couldn't be opened. Paste the code instead.")
    }

    @Test
    fun aDeviceWithNoCameraOffersNoScan() {
        camera(present = false)
        page()
        compose.onNodeWithText("Scan the code").assertDoesNotExist()
        compose.onNodeWithText("Paste the code").assertExists()
    }

    @Test
    fun theMachineCanStillBeEnteredByHand() {
        page()
        tap("Enter the details by hand")
        assertTrue(manual)
    }

    @Test
    fun aMachineTheAppHasIsNotAddedAgain() {
        test.seedMachine(testMachine())
        page()
        val request = held()
        assertEquals(listOf("m1"), request.machines.map { it.id })
        release(request, PairingOutcome.Duplicate("build-01"))
        compose.awaitText("You already have build-01")
        tap("Done")
        assertTrue(closed)
        assertEquals(
            1,
            runBlocking {
                test.graph.machines.machines
                    .first()
            }.size,
        )
    }

    @Test
    fun aCodePastedFromTheScanClosesTheCameraToo() {
        page()
        tap("Scan the code")
        compose.awaitText("see a code")
        held()
        tap("Cancel")
        compose.awaitText("Scan the code")
        compose.onNodeWithText("see a code").assertDoesNotExist()
    }

    @Test
    fun aRotationKeepsTheScanAndANewProcessStartsWithNone() {
        val restoration = StateRestorationTester(compose)
        page(restoration)
        tap("Scan the code")
        compose.awaitText("see a code")
        restoration.emulateSavedInstanceStateRestore()
        compose.awaitText("see a code")
        compose.runOnIdle { compose.activity.viewModelStore.clear() }
        restoration.emulateSavedInstanceStateRestore()
        compose.awaitText("Scan the code")
        compose.onNodeWithText("see a code").assertDoesNotExist()
    }

    @Test
    fun theScanAndTheDigitsStayOutOfScreenshots() {
        page()
        assertFalse(secure)
        tap("Scan the code")
        compose.awaitText("see a code")
        assertTrue(secure)
        tap("Stop scanning")
        compose.awaitText("Scan the code")
        assertFalse(secure)
        val request = held()
        test.core.emit(MobileEvent.Pairing(request.machineId, PairingStep.Confirming("042917")))
        compose.awaitText("042 917")
        assertTrue(secure)
        release(request, PairingOutcome.NotConfirmed)
        compose.awaitText("Not paired")
        assertFalse(secure)
    }

    @Test
    fun unreadableSettingsPairUnderTheDevicesOwnName() {
        test.close()
        val files = dir.newFolder()
        File(files, "settings.preferences_pb").writeBytes(byteArrayOf(0x7f, 0x01, 0x02, 0x03))
        start(files)
        page()
        assertEquals("Pixel-9", held().deviceName)
    }

    @Test
    fun aMachineThatCannotBeSavedIsSavedByARetry() {
        page()
        dir.root.setWritable(false)
        try {
            val request = held()
            release(request, request.paired())
            compose.awaitText("The pairing stopped.", substring = true)
        } finally {
            dir.root.setWritable(true)
        }
        tap("Retry")
        compose.awaitText("Paired with build-01")
        val saved =
            runBlocking {
                test.graph.machines.machines
                    .first()
            }
        assertEquals(listOf("build-01"), saved.map { it.label })
    }
}
