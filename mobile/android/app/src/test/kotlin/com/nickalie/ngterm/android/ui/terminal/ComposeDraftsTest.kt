package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.runtime.saveable.SaverScope
import com.nickalie.ngterm.core.ffi.PaneRef
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The text written for the panes, as upstream's `ComposeSheetTests` holds it to its own pane. */
class ComposeDraftsTest {
    private val pane = PaneRef("m1", "s1", "P1")
    private val other = PaneRef("m1", "s1", "P2")
    private val drafts = ComposeDrafts()

    private fun restored(): ComposeDrafts {
        val scope = SaverScope { true }
        val saved = with(ComposeDrafts.Saved) { scope.save(drafts) }
        return checkNotNull(ComposeDrafts.Saved.restore(checkNotNull(saved)))
    }

    @Test
    fun aDraftGoesOnlyIntoTheOpenPaneItWasWrittenFor() {
        assertNull(ComposeBlock.of(pane, shown = pane, takes = true))
        assertEquals(ComposeBlock.Paused, ComposeBlock.of(pane, shown = pane, takes = false))
        assertEquals(ComposeBlock.OtherPane, ComposeBlock.of(pane, shown = other, takes = true))
        assertEquals(ComposeBlock.OtherPane, ComposeBlock.of(pane, shown = null, takes = false))
    }

    @Test
    fun eachPaneKeepsItsOwnDraftUntilItIsDropped() {
        drafts.start(pane)
        drafts.write(pane, "one")
        drafts.close()
        drafts.start(other)
        drafts.write(other, "two")
        assertEquals("one", drafts.text(pane))
        drafts.drop(pane)
        assertEquals("another pane's draft stays open", other, drafts.open)
        assertEquals("", drafts.text(pane))
        drafts.drop(other)
        assertNull(drafts.open)
    }

    @Test
    fun textPastTheLimitIsRefusedWhole() {
        drafts.write(pane, "kept")
        drafts.write(pane, "x".repeat(DRAFT_CHARS + 1))
        assertEquals("kept", drafts.text(pane))
    }

    @Test
    fun theSavedStateBringsBackTheDraftsAndTheOpenOne() {
        drafts.write(pane, "one\ntwo")
        drafts.write(other, "three")
        drafts.start(pane)
        val back = restored()
        assertEquals(pane, back.open)
        assertEquals("one\ntwo", back.text(pane))
        assertEquals("three", back.text(other))
        drafts.close()
        assertNull(restored().open)
    }

    @Test
    fun theSavedStateLeavesOutWhatItHasNoRoomFor() {
        drafts.write(pane, "x".repeat(DRAFT_CHARS))
        drafts.write(other, "y".repeat(DRAFT_CHARS))
        val back = restored()
        assertEquals(DRAFT_CHARS, back.text(pane).length + back.text(other).length)
    }
}
