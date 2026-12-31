package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.performClick
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.ASK_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS

/**
 * Arms a job of the session's shell that stops the machine's app [stopAfterS] seconds later, runs [whileAway] (sh, with
 * the machine's scratch directory in `$w`) and starts the app again on the same state, as
 * `scripts/test-android-e2e.sh` started it. The live sessions keep running.
 *
 * The job's files go one by one: a typed line must fit the screen over the soft keyboard.
 */
internal fun SessionLinkDriver.armARelaunchOfTheMachinesApp(
    stopAfterS: Int,
    whileAway: String,
) {
    write(
        "qa-start.sh",
        "p=\"\$w/bin:\$w/stage/bin:/usr/bin:/bin\"\n" +
            "env -i NGTERM_STATE_DIR=\"\$w/s\" HOME=\"\$w/home\" PATH=\"\$p\" SHELL=/bin/bash USER=\"\$USER\" " +
            // without it the app knows no paired phone, and holds no question for the tests that follow
            "NGTERM_SSH_FIXTURE=\"\$w/pair\" LOGNAME=\"\$USER\" LANG=C.UTF-8 " +
            "nohup \"\$w/stage/bin/ngterm-headless\" --skip-agent-setup </dev/null >>\"\$w/headless.log\" 2>&1 &\n" +
            "echo \$! >\"\$w/headless.pid\"\n",
    )
    write("qa-away.sh", whileAway)
    write(
        "qa-relaunch.sh",
        "w=\$(cd \"\$HOME/..\" && pwd -P)\n" +
            "sleep $stopAfterS\n" +
            "app=\$(cat \"\$w/headless.pid\")\n" +
            "kill -TERM \"\$app\"\n" +
            "while kill -0 \"\$app\" 2>/dev/null; do sleep 0.1; done\n" +
            ". ./qa-away.sh\n" +
            ". ./qa-start.sh\n",
    )
    run("setsid sh qa-relaunch.sh </dev/null >qa-relaunch.log 2>&1 &\necho relaunch-armed\n")
    awaitTerminal("relaunch-armed")
}

private fun SessionLinkDriver.write(
    file: String,
    script: String,
) {
    run("cat >$file <<'EOF'\n${script}EOF\necho wrote-$file\n")
    awaitTerminal("wrote-$file")
}

/** Takes control of the shown pane when another device drives it, and gives the terminal the focus. */
internal fun SessionLinkDriver.driveThePane() {
    val driving = hasText(text(R.string.session_follower_title))
    val terminal = hasContentDescription(text(R.string.terminal_description))
    val covered = runCatching { compose.waitUntil(ASK_WAIT_MS) { nodes(driving) > 0 } }.isSuccess
    if (covered) compose.onAllNodes(driving)[0].performClick()
    // each cover over the pane takes the terminal out of the tree
    compose.waitUntil(CONNECT_WAIT_MS) { nodes(driving) == 0 && nodes(terminal) > 0 }
    focusTheTerminal()
}

/** Gives the shown terminal the focus, which a pane that attached again does not keep. */
internal fun SessionLinkDriver.focusTheTerminal() =
    compose.onNode(hasContentDescription(text(R.string.terminal_description))).performClick()
