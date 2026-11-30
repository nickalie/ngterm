#!/usr/bin/env python3
"""Watches a run of the iOS UI test plan for XCTest's idle waits that time out, for scripts/build-ios.sh.

Before and after each tap or key, XCTest waits until the app's run loop and its animations are idle. Now and then
on the iPad simulator the app never says its animations are: each such wait ends after a minute ("App animations
complete notification not received, will attempt to continue."), for the rest of that app process's life. The test
goes on, and passes minutes later or runs to its time allowance. Nothing in xcodebuild's output or in a passed
test's result says that it happened, or why.

The watcher reads what the test runner writes while it runs (a result bundle's
Staging/*/Diagnostics/*/*/StandardOutputAndStandardError.txt, which xcodebuild removes when it closes the bundle)
and ends nothing. In OUT it keeps:

- summary.txt, once a wait timed out and again at each change: how many idle waits timed out, and in which tests;
- at the first timed-out wait of each app process, what the app holds then (each best effort): the simulators'
  states, the processes, a sample of the test runner and of the app, and the animations on the app's layers, read
  through lldb. An animation that cannot end names the view: one on a layer with speed 0 never runs, so its
  delegate (a UIViewAnimationState) is never told it stopped.

It ends when the process PARENT is gone; build-ios.sh ends it when the plan's runs are over. OUT is the caller's to
empty before a run: a watcher ended as it starts would leave an earlier run's summary there.

Usage: scripts/ios-ui-idle-watch.py --bundles GLOB --parent PID --out DIR [--app NAME]
       scripts/ios-ui-idle-watch.py --self-test
"""

import argparse
import glob
import os
import shutil
import subprocess
import sys
import tempfile
import time

IDLE_TIMED_OUT = "App animations complete notification not received"
POLL = 5
COMMAND_TIMEOUT = 120
SUMMARY = "summary.txt"

# every window of the app, the system's own included (the keyboard's), then each animation on a layer under them:
# its key, itself, what it animates, its timing, its delegate, its layer (whose speed it runs at) and the layer's view
ANIMATIONS_LLDB = """\
expr -l objc -- @import UIKit
expr -l objc -O -- NSMutableArray *found = (NSMutableArray *)[NSMutableArray new]; \\
NSMutableArray *st = (NSMutableArray *)[NSMutableArray new]; \\
id ws = (id)[(id)NSClassFromString(@"UIWindow") \\
performSelector:(SEL)NSSelectorFromString(@"allWindowsIncludingInternalWindows:onlyVisibleWindows:") \\
withObject:(id)1 withObject:(id)0]; \\
for (id w in (NSArray *)ws) { (void)[found addObject:w]; (void)[st addObject:(id)[w layer]]; } \\
while ((unsigned long)[st count]) { id l = (id)[st lastObject]; (void)[st removeLastObject]; \\
for (id k in (NSArray *)[l animationKeys]) { id a = (id)[l animationForKey:k]; \\
(void)[found addObject:(id)[NSArray arrayWithObjects:@"animation", k, a, \\
(id)[a valueForKey:@"keyPath"] ?: (id)@"-", (id)[a valueForKey:@"duration"], (id)[a valueForKey:@"repeatCount"], \\
(id)[a valueForKey:@"repeatDuration"], (id)[a valueForKey:@"speed"], (id)[a valueForKey:@"removedOnCompletion"], \\
(id)[a valueForKey:@"delegate"] ?: (id)@"no delegate", l, (id)[l delegate] ?: (id)@"no layer delegate", nil]]; } \\
id subs = (id)[l sublayers]; if (subs) (void)[st addObjectsFromArray:(NSArray *)subs]; } \\
found
detach
"""


def runner_logs(bundles):
    """The test runner's logs of the runs writing the bundles `bundles` (a glob): not the app's own output."""
    tail = os.path.join("Staging", "*", "Diagnostics", "*", "*", "StandardOutputAndStandardError.txt")
    return sorted(glob.glob(os.path.join(bundles, tail)))


def read_stalls(path):
    """The tests of the log `path` with an idle wait that timed out, each with how many did."""
    stalls = {}
    test = "before the first test"
    try:
        with open(path, encoding="utf-8", errors="replace") as log:
            for line in log:
                if IDLE_TIMED_OUT in line:
                    stalls[test] = stalls.get(test, 0) + 1
                elif line.startswith("Test Case '") and "' started" in line:
                    test = line.split("'")[1]
    except OSError:
        pass
    return stalls


def summary_text(seen):
    """What `seen` (log path -> its tests' stalls) says, or "" when no wait timed out."""
    tests = {}
    for stalls in seen.values():
        for test, count in stalls.items():
            tests[test] = tests.get(test, 0) + count
    total = sum(tests.values())
    if not total:
        return ""
    lines = [
        "XCTest's wait for the app to be idle timed out "
        + str(total)
        + ' times, a minute each ("'
        + IDLE_TIMED_OUT
        + '"), in:'
    ]
    lines += ["  " + test + ": " + str(count) for test, count in sorted(tests.items())]
    return "\n".join(lines) + "\n"


def pids(name):
    done = subprocess.run(["pgrep", "-x", name], capture_output=True, text=True, check=False)
    return [int(word) for word in done.stdout.split()]


def save(out, name, command):
    """Writes what `command` prints into OUT/name: best effort, a diagnosis never fails the watcher."""
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=COMMAND_TIMEOUT, check=False)
        text = done.stdout + done.stderr
    except (OSError, subprocess.SubprocessError) as error:
        text = "couldn't run " + " ".join(command) + ": " + str(error) + "\n"
    with open(os.path.join(out, name), "w", encoding="utf-8") as report:
        report.write(text)


def diagnose(out, app, apps):
    """What the app processes `apps` hold while XCTest waits for one of them, into OUT/app-<pid>/."""
    for pid in apps:
        where = os.path.join(out, "app-" + str(pid))
        os.makedirs(where, exist_ok=True)
        save(where, "simulators.txt", ["xcrun", "simctl", "list", "devices"])
        save(where, "processes.txt", ["ps", "-axo", "pid,ppid,etime,state,comm"])
        for runner in pids(app + "UITests-Runner"):
            save(where, "runner-" + str(runner) + ".sample.txt", ["sample", str(runner), "5"])
        save(where, "app.sample.txt", ["sample", str(pid), "5"])
        script = os.path.join(where, "animations.lldb")
        with open(script, "w", encoding="utf-8") as commands:
            commands.write(ANIMATIONS_LLDB)
        save(where, "animations.txt", ["lldb", "--batch", "-p", str(pid), "-s", script])


def watch(bundles, out, parent_alive, app="NgTerm", poll=POLL, examine=diagnose, running=pids):
    """Watches the runs until `parent_alive` says no. `running` lists the pids of the processes named `app`."""
    os.makedirs(out, exist_ok=True)
    seen = {}
    written = ""
    examined = set()
    total = 0
    while True:
        alive = parent_alive()
        for path in runner_logs(bundles):
            # a log xcodebuild has removed keeps what was read from it
            seen[path] = read_stalls(path)
        text = summary_text(seen)
        if text != written:
            written = text
            with open(os.path.join(out, SUMMARY + ".new"), "w", encoding="utf-8") as report:
                report.write(text)
            os.replace(os.path.join(out, SUMMARY + ".new"), os.path.join(out, SUMMARY))
        now = sum(count for stalls in seen.values() for count in stalls.values())
        if now > total:
            total = now
            fresh = [pid for pid in running(app) if pid not in examined]
            examined.update(fresh)
            if fresh:
                examine(out, app, fresh)
        if not alive:
            return 0
        time.sleep(poll)


def self_test():
    with tempfile.TemporaryDirectory() as temp:
        out = os.path.join(temp, "ui-idle")
        bundles = os.path.join(temp, "UI-*.xcresult")

        def session(bundle):
            where = os.path.join(temp, bundle, "Staging", "1_Test", "Diagnostics", "NgTermUITests-A", "NgTermUITests-B")
            os.makedirs(where)
            return where

        phone = os.path.join(session("UI-ngterm-phone.xcresult"), "StandardOutputAndStandardError.txt")
        tablet_session = session("UI-ngterm-tablet.xcresult")
        tablet = os.path.join(tablet_session, "StandardOutputAndStandardError.txt")
        started = "Test Case '-[NgTermUITests.ChatTests testA]' started (Iteration 1 of 2).\n"
        other = "Test Case '-[NgTermUITests.ChatTests testB]' started (Iteration 1 of 2).\n"
        waited = "    t =    24.10s     Wait for com.nickalie.ngterm.ios to idle\n"
        timed_out = "    t =    84.13s " + IDLE_TIMED_OUT + ", will attempt to continue.\n"

        def write(path, text):
            with open(path, "w", encoding="utf-8") as log:
                log.write(text)

        # the app's own output beside the runner's log is not read
        write(os.path.join(tablet_session, "StandardOutputAndStandardError-com.nickalie.ngterm.ios.txt"), timed_out * 9)
        write(phone, started + waited)
        write(tablet, timed_out + started + (waited + timed_out) * 2 + other + waited + timed_out)
        assert runner_logs(bundles) == [phone, tablet], runner_logs(bundles)
        assert runner_logs(os.path.join(temp, "none-*.xcresult")) == []
        assert read_stalls(phone) == {}
        assert read_stalls(os.path.join(temp, "gone.txt")) == {}
        a, b = "-[NgTermUITests.ChatTests testA]", "-[NgTermUITests.ChatTests testB]"
        assert read_stalls(tablet) == {"before the first test": 1, a: 2, b: 1}, read_stalls(tablet)

        assert summary_text({phone: {}}) == ""
        said = summary_text({phone: {a: 1}, tablet: {a: 2, b: 1}})
        assert "timed out 4 times" in said and "  " + a + ": 3\n" in said and "  " + b + ": 1\n" in said, said

        examined = []

        def examine(where, app, apps):
            examined.append((app, list(apps)))

        def run(polls, apps):
            turns = iter(polls)
            return watch(bundles, out, lambda: next(turns), poll=0.01, examine=examine, running=lambda name: apps)

        # a run with no timed-out wait leaves nothing and examines nothing
        write(tablet, started + waited)
        assert run([True, False], [7]) == 0
        assert not examined and os.listdir(out) == [], (examined, os.listdir(out))

        # the first timed-out wait examines the app once; more of them in that process do not
        write(tablet, started + waited + timed_out)
        apps = [7]
        turns = iter([True, True, True, False])

        def step():
            turn = next(turns)
            with open(tablet, "a", encoding="utf-8") as log:
                log.write(waited + timed_out)
            return turn

        assert watch(bundles, out, step, poll=0.01, examine=examine, running=lambda name: apps) == 0
        assert examined == [("NgTerm", [7])], examined
        with open(os.path.join(out, SUMMARY), encoding="utf-8") as report:
            assert "timed out 5 times" in report.read()

        # the next app process that stalls is examined too; a log xcodebuild removed keeps its count
        examined.clear()
        turns = iter(["stalled", "relaunched", "closed"])

        def relaunch():
            turn = next(turns)
            if turn == "relaunched":
                with open(tablet, "a", encoding="utf-8") as log:
                    log.write(other + waited + timed_out)
                apps[:] = [7, 9]
            elif turn == "closed":
                shutil.rmtree(os.path.join(temp, "UI-ngterm-tablet.xcresult", "Staging"))
            return turn != "closed"

        assert watch(bundles, out, relaunch, poll=0.01, examine=examine, running=lambda name: apps) == 0
        assert examined == [("NgTerm", [7]), ("NgTerm", [9])], examined
        with open(os.path.join(out, SUMMARY), encoding="utf-8") as report:
            text = report.read()
            assert "timed out 6 times" in text and b + ": 1" in text, text

        # the last read comes after the parent is gone: what the run wrote at its end is counted
        write(phone, started + waited + timed_out)
        assert run([False], []) == 0
        with open(os.path.join(out, SUMMARY), encoding="utf-8") as report:
            assert "timed out 1 times" in report.read()

        # diagnose never fails, whatever tools the host lacks
        diagnose(out, "NoSuchAppOfThisName", [os.getpid()])
        assert os.path.isfile(os.path.join(out, "app-" + str(os.getpid()), "animations.txt"))
    print("ios-ui-idle-watch self-test: ok")


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def main(argv):
    if argv == ["--self-test"]:
        self_test()
        return 0
    parser = argparse.ArgumentParser(description="Watch the iOS UI test plan's idle waits (see the header).")
    parser.add_argument("--bundles", required=True)
    parser.add_argument("--parent", required=True, type=int)
    parser.add_argument("--out", required=True)
    parser.add_argument("--app", default="NgTerm")
    args = parser.parse_args(argv)
    return watch(args.bundles, args.out, lambda: alive(args.parent), app=args.app)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
