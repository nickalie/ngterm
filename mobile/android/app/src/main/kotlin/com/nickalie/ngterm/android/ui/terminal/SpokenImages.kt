package com.nickalie.ngterm.android.ui.terminal

import android.content.ComponentCallbacks2
import android.content.res.Configuration
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import com.nickalie.ngterm.android.R

/** What TalkBack says of the images on [state]'s screen: how many, `null` for none. */
@Composable
internal fun spokenImages(state: TerminalState): String? {
    val shown = state.imagesShown
    return if (shown > 0) pluralStringResource(R.plurals.terminal_images, shown, shown) else null
}

/** While the view is there, gives the memory of [state]'s images back when Android asks and the app is not in view. */
@Composable
internal fun TrimImagesWithMemory(state: TerminalState) {
    val context = LocalContext.current.applicationContext
    DisposableEffect(context, state) {
        val callbacks = TrimsImages(state)
        context.registerComponentCallbacks(callbacks)
        onDispose { context.unregisterComponentCallbacks(callbacks) }
    }
}

private class TrimsImages(
    private val state: TerminalState,
) : ComponentCallbacks2 {
    override fun onTrimMemory(level: Int) {
        if (level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) state.trim()
    }

    override fun onConfigurationChanged(newConfig: Configuration) = Unit

    @Deprecated("onTrimMemory has it")
    override fun onLowMemory() = Unit
}
