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

    // [held], as the process has them, after the app's saved state came back
    private fun restored(held: ComposeDrafts = ComposeDrafts()): ComposeDrafts {
        val scope = SaverScope { true }
        val saved = with(ComposeDrafts.saver(drafts)) { scope.save(drafts) }
        return checkNotNull(ComposeDrafts.saver(held).restore(checkNotNull(saved)))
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
        drafts.write(pane, "x".repeat(SAVED_CHARS))
        drafts.write(other, "y".repeat(SAVED_CHARS))
        val back = restored()
        assertEquals(SAVED_CHARS, back.text(pane).length + back.text(other).length)
    }

    @Test
    fun theSavedStateChangesNothingWhileTheProcessHoldsTheDrafts() {
        drafts.write(pane, "x".repeat(SAVED_CHARS + 1))
        drafts.write(other, "two")
        val back = restored(held = drafts)
        assertEquals(SAVED_CHARS + 1, back.text(pane).length)
        assertEquals("two", back.text(other))
    }
}
