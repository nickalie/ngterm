package com.nickalie.ngterm.android.ui.page

import com.nickalie.ngterm.android.data.OpenPage
import com.nickalie.ngterm.android.data.Pages
import com.nickalie.ngterm.android.data.PagesState
import com.nickalie.ngterm.android.data.SessionKey

/** What the user does with a page, and with a page session. */
data class PageActions(
    val onClose: (OpenPage) -> Unit = {},
    val onHide: (OpenPage, Boolean) -> Unit = { _, _ -> },
    val onReload: (OpenPage) -> Unit = {},
    val onRetry: (OpenPage) -> Unit = {},
    val onNavigate: (OpenPage, forward: Boolean) -> Unit = { _, _ -> },
    val onSearch: (OpenPage) -> Unit = {},
    val onOfferAnswered: (OpenPage) -> Unit = {},
    val onFilesNoteRead: (OpenPage) -> Unit = {},
    val onDownloadNoteRead: (OpenPage) -> Unit = {},
    val onOpen: (SessionKey) -> Unit = {},
    val onLeave: (SessionKey) -> Unit = {},
) {
    companion object {
        /** The actions of [pages]; [onLeave] leaves a page session and closes its view. */
        fun of(
            pages: Pages,
            onLeave: (SessionKey) -> Unit = pages::leave,
        ) = PageActions(
            onClose = { if (it.page.isSession) onLeave(it.session) else pages.close(it) },
            onHide = pages::hide,
            onReload = pages::reload,
            onRetry = pages::retry,
            onNavigate = pages::navigate,
            onSearch = pages::search,
            onOfferAnswered = pages::offerAnswered,
            onFilesNoteRead = pages::filesNoteRead,
            onDownloadNoteRead = pages::downloadNoteRead,
            onOpen = pages::open,
            onLeave = onLeave,
        )
    }
}

/** The pages as the session view shows them: those open ([state]) and what the user does with them ([actions]). */
data class ShownPages(
    val state: PagesState = PagesState(),
    val actions: PageActions = PageActions(),
)
