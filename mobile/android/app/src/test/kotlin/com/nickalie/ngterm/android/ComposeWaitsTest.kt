package com.nickalie.ngterm.android

import android.os.Handler
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import kotlin.concurrent.thread

@RunWith(RobolectricTestRunner::class)
class ComposeWaitsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun aWaitRunsWhatAStoreBringsToTheMainThreadAfterItBegan() {
        var asked = false
        var arrived = false
        compose.awaitStore {
            if (!asked) {
                asked = true
                thread { Handler(Looper.getMainLooper()).post { arrived = true } }
            }
            arrived
        }
    }
}
