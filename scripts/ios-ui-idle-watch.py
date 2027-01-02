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
- at the first timed-out wait of each app process, what the app holds then (each best effort): the simulators' states,
  the processes, a sample of the test runner and of the app, and, read through lldb, whether view animations are on,
  the state of UIKit's in-process animations and the animations on the app's layers. An animation that cannot end
  names the view: one on a layer with speed 0 never runs, so its delegate (a UIViewAnimationState) is never told it
  stopped. lldb stops the app while it reads them, for some seconds: a test that queries the app then waits that long
  too.

It examines only the apps of the simulator that the file SIMULATOR_FILE names (build-ios.sh writes the booted
simulator's UDID into it), not an app of the same name in another simulator on the Mac. While that file names no
simulator, it examines no app. Without --simulator-file it examines each app of that name.

It ends when the process PARENT is gone, or at SIGTERM, with the command it runs and each process in that command's
process group (lldb's debugserver has a group of its own, and ends when lldb's connection closes); build-ios.sh
ends it when the plan's runs are over. OUT is the caller's to empty before a run: a watcher ended as it starts would
leave an earlier run's summary there.

Usage: scripts/ios-ui-idle-watch.py --bundles GLOB --parent PID --out DIR [--app NAME] [--simulator-file FILE]
       scripts/ios-ui-idle-watch.py --self-test
"""

import argparse
import glob
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time

IDLE_TIMED_OUT = "App animations complete notification not received"
POLL = 1
COMMAND_TIMEOUT = 120
SUMMARY = "summary.txt"

# lldb stops at the first command that fails, and a private name can go from UIKit: the others still run
KEEP_GOING = "settings set interpreter.stop-command-source-on-error false"

# lldb reads one command per line and joins none: Python joins the lines here.
#
# First whether UIKit's view animations are on (the UI tests launch the app with them off) and what its in-process
# animations, which are on no layer, hold. Then every window of the app, the system's own included (the keyboard's),
# and each animation on a layer under them: its key, itself, what it animates, its timing, its delegate, its layer,
# that layer's speed and view
ANIMATIONS_LLDB = """\
expr -l objc -- @import UIKit
expr -l objc -O -- (id)[NSString stringWithFormat:@"view animations enabled: %d", (int)[UIView areAnimationsEnabled]]
expr -l objc -O -- (id)[(id)[(id)NSClassFromString(@"UIViewInProcessAnimationManager") \
performSelector:(SEL)NSSelectorFromString(@"sharedManager")] \
performSelector:(SEL)NSSelectorFromString(@"_ivarDescription")]
expr -l objc -O -- NSMutableArray *found = (NSMutableArray *)[NSMutableArray new]; \
NSMutableArray *st = (NSMutableArray *)[NSMutableArray new]; \
id ws = (id)[(id)NSClassFromString(@"UIWindow") \
performSelector:(SEL)NSSelectorFromString(@"allWindowsIncludingInternalWindows:onlyVisibleWindows:") \
withObject:(id)1 withObject:(id)0]; \
for (id w in (NSArray *)ws) { (void)[found addObject:w]; (void)[st addObject:(id)[w layer]]; } \
while ((unsigned long)[st count]) { id l = (id)[st lastObject]; (void)[st removeLastObject]; \
for (id k in (NSArray *)[l animationKeys]) { id a = (id)[l animationForKey:k]; \
(void)[found addObject:(id)[NSArray arrayWithObjects:@"animation", k, a, \
(id)[a valueForKey:@"keyPath"] ?: (id)@"-", (id)[a valueForKey:@"duration"], (id)[a valueForKey:@"repeatCount"], \
(id)[a valueForKey:@"repeatDuration"], (id)[a valueForKey:@"speed"], (id)[a valueForKey:@"removedOnCompletion"], \
(id)[a valueForKey:@"delegate"] ?: (id)@"no delegate", l, @"layer speed", (id)[l valueForKey:@"speed"], \
(id)[l delegate] ?: (id)@"no layer delegate", nil]]; } \
id subs = (id)[l sublayers]; if (subs) (void)[st addObjectsFromArray:(NSArray *)subs]; } \
found
detach
"""


def runner_logs(bundles):
    """The test runner's logs of the runs writing the bundles `bundles` (a glob): not the app's own output."""
    tail = os.path.join("Staging", "*", "Diagnostics", "*", "*", "StandardOutputAndStandardError.txt")
    return sorted(glob.glob(os.path.join(bundles, tail)))


def read_stalls(path):
    """The tests of the log `path` with an idle wait that timed out, each with how many did; None if it can't be read."""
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
        return None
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


def matching(listing, name, simulator=None):
    """The pids in `listing` (ps's "pid args" lines) that run NAME.app/NAME, of the simulator `simulator` if given.

    Not by the process name: macOS keeps 16 characters of it, and "NgTermUITests-Runner" is longer.
    """
    binary = "/" + name + ".app/" + name
    device = None if simulator is None else "/Devices/" + simulator + "/"
    found = []
    for line in listing.splitlines():
        pid, _, args = line.strip().partition(" ")
        args = args.lstrip()
        end = args.find(binary)
        if end < 0 or args[end + len(binary) : end + len(binary) + 1] not in ("", " "):
            continue
        if device is not None and device not in args[:end]:
            continue
        if pid.isdigit():
            found.append(int(pid))
    return found


def booted(path):
    """The simulator UDID in the file `path`, or None when there is none."""
    if path is None:
        return None
    try:
        with open(path, encoding="utf-8") as named:
            return named.read().strip() or None
    except OSError:
        return None


def pids(name, simulator=None):
    try:
        done = subprocess.run(["ps", "-axo", "pid=,args="], capture_output=True, text=True, check=False)
    except OSError:
        return []
    return matching(done.stdout, name, simulator)


def held(command, timeout=COMMAND_TIMEOUT):
    """What `command` prints. It runs in its own process group, which ends with it, at its time limit too."""
    # a launcher such as xcrun or the lldb shim can leave its child running when only the launcher is killed
    with subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True
    ) as process:
        try:
            return process.communicate(timeout=timeout)[0]
        finally:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass


def save(out, name, command, timeout=COMMAND_TIMEOUT):
    """Writes what `command` prints into OUT/name: best effort, a diagnosis never fails the watcher."""
    try:
        text = held(command, timeout)
    except (OSError, subprocess.SubprocessError) as error:
        said = getattr(error, "output", None) or b""
        text = said.decode("utf-8", "replace") if isinstance(said, bytes) else said
        text += "couldn't run " + " ".join(command) + ": " + str(error) + "\n"
    with open(os.path.join(out, name), "w", encoding="utf-8") as report:
        report.write(text)


def diagnose(out, app, apps, running=pids):
    """What the app processes `apps` hold while XCTest waits for one of them, into OUT/app-<pid>/."""
    for pid in apps:
        where = os.path.join(out, "app-" + str(pid))
        os.makedirs(where, exist_ok=True)
        save(where, "simulators.txt", ["xcrun", "simctl", "list", "devices"])
        save(where, "processes.txt", ["ps", "-axo", "pid,ppid,etime,state,comm"])
        for runner in running(app + "UITests-Runner"):
            save(where, "runner-" + str(runner) + ".sample.txt", ["sample", str(runner), "5"])
        save(where, "app.sample.txt", ["sample", str(pid), "5"])
        script = os.path.join(where, "animations.lldb")
        with open(script, "w", encoding="utf-8") as commands:
            commands.write(ANIMATIONS_LLDB)
        save(where, "animations.txt", ["lldb", "--batch", "-O", KEEP_GOING, "-p", str(pid), "-s", script])


def answer_requests(app, running, seen):
    """Probe 2632: the test asks for a dump with a file request-<label>, and waits for done-<label>."""
    probe = os.environ.get("PROBE_DIR", "/nonexistent")
    for request in sorted(glob.glob(os.path.join(probe, "request-*"))):
        label = os.path.basename(request)[len("request-") :]
        os.rename(request, os.path.join(probe, "taken-" + label))
        where = os.path.join(probe, label)
        os.makedirs(where, exist_ok=True)
        if label == "stress":
            for _ in range(3):
                subprocess.Popen(["yes"], stdout=subprocess.DEVNULL, start_new_session=True)
        else:
            for path in seen:
                try:
                    with open(path, encoding="utf-8", errors="replace") as log:
                        tail = log.readlines()[-150:]
                    with open(os.path.join(where, "runner-tail.txt"), "a", encoding="utf-8") as kept:
                        kept.writelines(tail)
                except OSError:
                    pass
            here = os.path.dirname(os.path.abspath(__file__))
            symbols = "1" if label.startswith("adds-0") else "0"
            for pid in running(app):
                lldb = ["env", "PROBE_SYMBOLS=" + symbols, "lldb", "--batch", "-O", KEEP_GOING, "-p", str(pid)]
                lldb += ["-o", "command script import " + os.path.join(here, "probe_idle_lldb.py")]
                save(where, "app-" + str(pid) + ".txt", lldb, timeout=300)
                if label.startswith("stall"):
                    save(where, "app-" + str(pid) + ".sample.txt", ["sample", str(pid), "3"])
        open(os.path.join(probe, "done-" + label), "w", encoding="utf-8").close()


def watch(bundles, out, parent_alive, app="NgTerm", poll=POLL, examine=diagnose, running=pids, read=read_stalls):
    """Watches the runs until `parent_alive` says no. `running` lists the pids of the processes named `app`."""
    os.makedirs(out, exist_ok=True)
    seen = {}
    written = ""
    examined = set()
    total = 0
    while True:
        alive = parent_alive()
        for path in runner_logs(bundles):
            # a log xcodebuild has removed, even between the glob and the read, keeps what was read from it
            stalls = read(path)
            if stalls is not None:
                seen[path] = stalls
        text = summary_text(seen)
        if text != written:
            written = text
            with open(os.path.join(out, SUMMARY + ".new"), "w", encoding="utf-8") as report:
                report.write(text)
            os.replace(os.path.join(out, SUMMARY + ".new"), os.path.join(out, SUMMARY))
        now = sum(count for stalls in seen.values() for count in stalls.values())
        total = now
        answer_requests(app, running, seen)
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
        assert read_stalls(os.path.join(temp, "gone.txt")) is None
        a, b = "-[NgTermUITests.ChatTests testA]", "-[NgTermUITests.ChatTests testB]"
        assert read_stalls(tablet) == {"before the first test": 1, a: 2, b: 1}, read_stalls(tablet)

        assert summary_text({phone: {}}) == ""
        said = summary_text({phone: {a: 1}, tablet: {a: 2, b: 1}})
        assert "timed out 4 times" in said and "  " + a + ": 3\n" in said and "  " + b + ": 1\n" in said, said

        examined = []

        def examine(where, app, apps):
            examined.append((app, list(apps)))

        def run(polls, apps, read=read_stalls):
            turns = iter(polls)
            return watch(
                bundles, out, lambda: next(turns), poll=0.01, examine=examine, running=lambda name: apps, read=read
            )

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

        # a log removed between the glob and the read keeps its count
        removed = iter([True, False])

        def remove_on_read(path):
            if path == tablet and next(removed, False):
                return read_stalls(path)
            return None

        write(phone, started + waited)
        os.makedirs(tablet_session)
        write(tablet, started + timed_out)
        assert run([True, True, False], [11], read=remove_on_read) == 0
        with open(os.path.join(out, SUMMARY), encoding="utf-8") as report:
            assert "timed out 1 times" in report.read()

        # the apps are found by their path, the runner's name past 16 characters too, and only on the simulator given
        udid = "0A1B2C3D-0000-1111-2222-333344445555"
        container = "/Users/me/Library/Developer/CoreSimulator/Devices/"
        listing = "\n".join(
            [
                "  101 " + container + udid + "/data/Containers/Bundle/Application/X/NgTerm.app/NgTerm",
                "  102 " + container + "OTHER/data/Containers/Bundle/Application/Y/NgTerm.app/NgTerm -flag",
                "  103 " + container + udid + "/data/Containers/Bundle/Application/Z/"
                "NgTermUITests-Runner.app/NgTermUITests-Runner",
                "  104 " + container + udid + "/data/Containers/Bundle/Application/W/NgTerm.app/NgTermHelper",
                "  105 python3 scripts/ios-ui-idle-watch.py --app NgTerm",
            ]
        )
        assert matching(listing, "NgTerm", udid) == [101], matching(listing, "NgTerm", udid)
        assert matching(listing, "NgTerm") == [101, 102], matching(listing, "NgTerm")
        assert matching(listing, "NgTermUITests-Runner", udid) == [103]
        named = os.path.join(temp, "booted-simulator")
        assert booted(named) is None and booted(None) is None
        write(named, udid + "\n")
        assert booted(named) == udid

        # with --simulator-file, only that simulator's apps, and none while the file names no simulator
        found = []

        def find(name, simulator=None):
            found.append((name, simulator))
            return [1]

        def examine_with(where, app, apps, running):
            found.append(("examined", running(app + "UITests-Runner")))

        missing = os.path.join(temp, "no-simulator-yet")
        assert runners(missing, find)[0]("NgTerm") == [] and not found
        running, examine = runners(named, find, examine_with)
        assert running("NgTerm") == [1] and found == [("NgTerm", udid)], found
        examine(out, "NgTerm", [1])
        assert found[1:] == [("NgTermUITests-Runner", udid), ("examined", [1])], found
        found.clear()
        assert runners(None, find)[0]("NgTerm") == [1] and found == [("NgTerm", None)], found

        # a command that runs too long ends, with what it started, and what it said until then is kept
        start = time.monotonic()
        save(out, "slow.txt", ["sh", "-c", "echo found so far; sleep 30 & wait"], timeout=0.5)
        assert time.monotonic() - start < 10
        with open(os.path.join(out, "slow.txt"), encoding="utf-8") as report:
            said = report.read()
        assert said.startswith("found so far\ncouldn't run"), said

        sigterm_ends_what_the_watcher_runs(temp, udid, timed_out)

        # lldb takes each line of its script as a whole command
        for line in ANIMATIONS_LLDB.splitlines():
            assert line.split(" ")[0] in ("expr", "detach") and not line.endswith("\\"), line
            for opening, closing in ("()", "[]", "{}"):
                assert line.count(opening) == line.count(closing), line

        # diagnose never fails, whatever tools the host lacks
        diagnose(out, "NoSuchAppOfThisName", [os.getpid()])
        assert os.path.isfile(os.path.join(out, "app-" + str(os.getpid()), "animations.txt"))
    print("ios-ui-idle-watch self-test: ok")


WATCHER_UNDER_TEST = """\
import importlib.util, os, sys
path, bundles, out, simulator_file, record, held_pid = sys.argv[1:]
spec = importlib.util.spec_from_file_location("watcher", path)
watcher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(watcher)
def pids(name, simulator=None):
    with open(record, "a", encoding="utf-8") as calls:
        calls.write(name + " " + str(simulator) + "\\n")
    return [4242]
def diagnose(out, app, apps, running):
    running(app + "UITests-Runner")
    watcher.save(out, "held.txt", ["sh", "-c", "sleep 60 & echo $! > " + held_pid + "; wait"])
watcher.pids = pids
watcher.diagnose = diagnose
args = ["--bundles", bundles, "--parent", str(os.getppid()), "--out", out, "--simulator-file", simulator_file]
sys.exit(watcher.main(args))
"""


def gone(pid):
    """Whether the process `pid` has ended (a zombie has)."""
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True, check=False)
    return state.stdout.strip()[:1] in ("", "Z")


def sigterm_ends_what_the_watcher_runs(temp, udid, timed_out):
    """main at SIGTERM ends a diagnosis that runs, the child of a launcher too; it examines only the simulator given."""
    where = os.path.join(temp, "term")
    log = os.path.join(where, "UI-x.xcresult", "Staging", "1_Test", "Diagnostics", "A", "B")
    os.makedirs(log)
    with open(os.path.join(log, "StandardOutputAndStandardError.txt"), "w", encoding="utf-8") as runner_log:
        runner_log.write(timed_out)
    simulator_file = os.path.join(where, "booted-simulator")
    with open(simulator_file, "w", encoding="utf-8") as named:
        named.write(udid + "\n")
    record = os.path.join(where, "calls.txt")
    held_pid = os.path.join(where, "held.pid")
    bundles = os.path.join(where, "UI-*.xcresult")
    out = os.path.join(where, "ui-idle")
    command = [sys.executable, "-c", WATCHER_UNDER_TEST, os.path.abspath(__file__), bundles, out]
    with subprocess.Popen(command + [simulator_file, record, held_pid]) as watcher:
        try:
            deadline = time.monotonic() + 20
            while not (os.path.isfile(held_pid) and os.path.getsize(held_pid)):
                assert watcher.poll() is None and time.monotonic() < deadline, "the diagnosis never started"
                time.sleep(0.05)
            with open(held_pid, encoding="utf-8") as started:
                sleeper = int(started.read())
            watcher.send_signal(signal.SIGTERM)
            ended = watcher.wait(timeout=10)
        finally:
            if watcher.poll() is None:
                watcher.kill()
    deadline = time.monotonic() + 5
    while not gone(sleeper):
        if time.monotonic() > deadline:
            os.kill(sleeper, signal.SIGKILL)
            raise AssertionError("the diagnosis outlived the watcher")
        time.sleep(0.05)
    assert ended == 128 + signal.SIGTERM, ended
    with open(record, encoding="utf-8") as calls:
        said = calls.read().splitlines()
    assert said == ["NgTerm " + udid, "NgTermUITests-Runner " + udid], said


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def stop(signum, frame):
    # SystemExit goes through held, which kills the process group of a sample or lldb that runs; a TERM sent again
    # must not cut that short
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    sys.exit(128 + signum)


def runners(simulator_file, find=None, examine_with=None):
    """The `running` and `examine` of watch for the simulator that the file `simulator_file` names, if given."""
    find = find or pids
    examine_with = examine_with or diagnose

    def running(name):
        if simulator_file is None:
            return find(name)
        simulator = booted(simulator_file)
        return [] if simulator is None else find(name, simulator)

    def examine(out, app, apps):
        examine_with(out, app, apps, running=running)

    return running, examine


def main(argv):
    if argv == ["--self-test"]:
        self_test()
        return 0
    signal.signal(signal.SIGTERM, stop)
    parser = argparse.ArgumentParser(description="Watch the iOS UI test plan's idle waits (see the header).")
    parser.add_argument("--bundles", required=True)
    parser.add_argument("--parent", required=True, type=int)
    parser.add_argument("--out", required=True)
    parser.add_argument("--app", default="NgTerm")
    parser.add_argument("--simulator-file")
    args = parser.parse_args(argv)

    running, examine = runners(args.simulator_file)
    return watch(args.bundles, args.out, lambda: alive(args.parent), app=args.app, examine=examine, running=running)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
