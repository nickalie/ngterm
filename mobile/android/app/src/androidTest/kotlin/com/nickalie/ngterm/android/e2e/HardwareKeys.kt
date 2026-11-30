package com.nickalie.ngterm.android.e2e

import android.app.Instrumentation
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyCharacterMap
import android.view.KeyEvent
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue

/**
 * The keys a hardware keyboard sends for [text], as `input text` sends them, each stamped when it is sent.
 *
 * `input text` stamps all the keys of its text when it starts, and the system drops a key stamped more than ten seconds
 * before it is dispatched as stale. On a loaded device the input method takes up to half a second for each key, so the
 * last keys of a longer text were lost. Here each key is sent once the one before is handled, and a key the system
 * does not take fails the test.
 */
internal fun Instrumentation.typeKeys(text: String) {
    val keys = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD).getEvents(text.toCharArray())
    assertNotNull("a hardware keyboard types $text", keys)
    keys.forEach { send(it.action, it.keyCode, it.metaState) }
}

/** A press and release of [keyCode] on a hardware keyboard, each stamped when it is sent, as [typeKeys] sends them. */
internal fun Instrumentation.pressKey(keyCode: Int) {
    send(KeyEvent.ACTION_DOWN, keyCode, 0)
    send(KeyEvent.ACTION_UP, keyCode, 0)
}

private fun Instrumentation.send(
    action: Int,
    keyCode: Int,
    metaState: Int,
) {
    val now = SystemClock.uptimeMillis()
    val device = KeyCharacterMap.VIRTUAL_KEYBOARD
    val event = KeyEvent(now, now, action, keyCode, 0, metaState, device, 0, 0, InputDevice.SOURCE_KEYBOARD)
    val taken = uiAutomation.injectInputEvent(event, true)
    assertTrue("the system took the key ${KeyEvent.keyCodeToString(keyCode)}", taken)
}
