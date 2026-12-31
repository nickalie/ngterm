package com.nickalie.ngterm.android.ui.page

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.widget.FrameLayout
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.net.toUri
import androidx.core.view.isNotEmpty
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.OpenPage
import com.nickalie.ngterm.android.data.sentence
import com.nickalie.ngterm.android.page.PageBrowser
import com.nickalie.ngterm.android.page.groundOf
import com.nickalie.ngterm.android.ui.components.Banner
import com.nickalie.ngterm.android.ui.components.ConfirmDialog
import com.nickalie.ngterm.android.ui.components.ErrorState
import com.nickalie.ngterm.android.ui.components.PanelAction
import com.nickalie.ngterm.android.ui.components.SectionAction
import com.nickalie.ngterm.android.ui.components.underCover
import com.nickalie.ngterm.android.ui.session.Opening
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.android.ui.theme.StatusTone
import com.nickalie.ngterm.core.ffi.PageLoad

/**
 * A page over what it covers: its bar, what the user must know of it, and its content. While it has nothing to show,
 * its place says that it loads, or why it did not with Retry; a load that failed and left the content says so in a
 * banner. A page that asks for files, or wants one to download, says that a phone has none for it. An address that the
 * page may not open itself is offered to the browser, and nothing opens unasked. [reconnecting] is the machine's name
 * while the page's connection is away and the core tries again. A page over the selected pane, or over all of them
 * ([selected]), takes the keyboard from the terminal under it; one over another pane leaves it to the pane that has it.
 * Back goes a step back in a page that can, before it leaves the page.
 */
@Composable
fun PageCover(
    open: OpenPage,
    actions: PageActions,
    modifier: Modifier = Modifier,
    reconnecting: String? = null,
    selected: Boolean = true,
) {
    val page = open.page
    val keyboard = LocalSoftwareKeyboardController.current
    val focus = LocalFocusManager.current
    LaunchedEffect(open.id) {
        if (selected) {
            // the terminal under the page gives its keyboard back: nothing typed may reach it unseen
            focus.clearFocus()
            keyboard?.hide()
        }
    }
    BackHandler(enabled = page.navigation && page.canGoBack && open.shows) { actions.onNavigate(open, false) }
    val title = stringResource(R.string.page_title, page.name)
    Column(
        modifier
            .fillMaxSize()
            .background(Color(groundOf(page)))
            .semantics { paneTitle = title }
            .testTag("page-${page.name}"),
    ) {
        PageBar(open, actions)
        Notes(open, actions, reconnecting)
        Box(Modifier.weight(1f).fillMaxWidth()) {
            key(open.id) {
                PageContent(open.browser, Modifier.alpha(if (open.shows) 1f else 0f).underCover(!open.shows))
            }
            if (!open.shows) Standing(open, actions)
        }
    }
    open.offer?.let { address ->
        val context = LocalContext.current
        ConfirmDialog(
            title = stringResource(R.string.page_offer_title),
            body = address,
            confirmLabel = stringResource(R.string.page_offer_open),
            onConfirm = {
                actions.onOfferAnswered(open)
                context.openInBrowser(address)
            },
            onDismiss = { actions.onOfferAnswered(open) },
            destructive = false,
        )
    }
}

// the page's own view, which outlives this place: another activity, or another place, takes it over as it is
@Composable
private fun PageContent(
    browser: PageBrowser,
    modifier: Modifier = Modifier,
) {
    AndroidView(
        factory = { context -> FrameLayout(context).apply { addView(browser.attach(context)) } },
        modifier = modifier.fillMaxSize().testTag("page-content"),
        onRelease = { place -> if (place.isNotEmpty()) browser.detach() },
    )
}

// what stands in the content's place while there is none
@Composable
private fun Standing(
    open: OpenPage,
    actions: PageActions,
) {
    Box(
        Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background),
        contentAlignment = Alignment.Center,
    ) {
        val load = open.page.load
        if (load is PageLoad.Failed) {
            ErrorState(
                title = stringResource(R.string.page_failed_title, open.page.name),
                body = sentence(load.reason),
                action = PanelAction(stringResource(R.string.action_retry), onClick = { actions.onReload(open) }),
            )
        } else {
            Opening(stringResource(R.string.page_loading, open.page.name))
        }
    }
}

@Composable
private fun Notes(
    open: OpenPage,
    actions: PageActions,
    reconnecting: String?,
) {
    val place = Modifier.padding(NgtermTheme.spacing.sm)
    if (reconnecting != null) {
        Banner(
            StatusTone.Connecting,
            stringResource(R.string.page_reconnecting_title, reconnecting),
            place,
            note = stringResource(R.string.page_reconnecting_body),
        )
    }
    val load = open.page.load
    if (load is PageLoad.Failed && open.shows) {
        Banner(
            StatusTone.Error,
            stringResource(R.string.page_failed_banner),
            place,
            action = SectionAction(stringResource(R.string.action_retry)) { actions.onReload(open) },
            note = sentence(load.reason),
        )
    }
    if (open.page.wantsFiles && !open.filesNoteRead) {
        Banner(
            StatusTone.Attention,
            stringResource(R.string.page_files_title),
            place,
            onDismiss = { actions.onFilesNoteRead(open) },
            note = stringResource(R.string.page_files_body),
        )
    }
    if (open.downloadRefused && open.shows) {
        Banner(
            StatusTone.Attention,
            stringResource(R.string.page_download_title),
            place,
            onDismiss = { actions.onDownloadNoteRead(open) },
            note = stringResource(R.string.page_download_body),
        )
    }
}

// the browser alone: a plain view of the address could go to another app that claims it
private fun Context.openInBrowser(address: String) {
    val browser = Intent.makeMainSelectorActivity(Intent.ACTION_MAIN, Intent.CATEGORY_APP_BROWSER)
    try {
        startActivity(browser.setData(address.toUri()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (_: ActivityNotFoundException) {
        // the device has no browser
    }
}
