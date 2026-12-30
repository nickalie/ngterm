package com.nickalie.ngterm.android.ui.machines

import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The command that the host key question gives for the machine's own fingerprints. */
@RunWith(RobolectricTestRunner::class)
class HostKeyCommandTest {
    @get:Rule
    val compose = createComposeRule()

    private fun asks(
        address: String,
        command: String,
    ) {
        compose.setContent { NgtermTheme { HostKeyQuestion("build-01", address, "SHA256:made-up", onAnswer = {}) } }
        compose.onNodeWithText(command).assertExists()
    }

    @Test
    fun anotherPortIsNamed() =
        asks("nick@build-01.lan:2222", "ssh-keyscan -p 2222 localhost 2>/dev/null | ssh-keygen -lf -")

    @Test
    fun sshsOwnPortIsNot() = asks("nick@fe80::1:22", "ssh-keyscan localhost 2>/dev/null | ssh-keygen -lf -")
}
