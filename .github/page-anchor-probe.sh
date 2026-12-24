#!/bin/bash
# The passes of the test with and without the change, each in a new process, while console windows open.
mkdir -p probe-logs
m=html_overlay::webview2::native::native_tests
outer=$m::the_browser_outlives_the_last_page_in_an_isolated_process
pass() { # <name> <program> <number>
  if timeout 120 "$RUNNER_TEMP/$2.exe" --exact $outer > "probe-logs/$1-$3.out" 2>&1; then r=ok; else r=FAILED; fi
  echo "$1 $3 $r $(grep -h -m1 'took keyboard focus' "probe-logs/$1-$3.out")" | tee -a probe-logs/results.txt
}
child() { # <name> <mutant> <number>
  if MUTANT=$2 W_GPUI_SYSTEM_CHILD=$m::last_page_child timeout 120 "$RUNNER_TEMP/mutant.exe" --exact $m::last_page_child \
    --ignored --nocapture > "probe-logs/$1-$3.out" 2>&1; then r=ok; else r=FAILED; fi
  echo "$1 $3 $r $(grep -h 'PROBE\|took keyboard focus' "probe-logs/$1-$3.out" | tr '\n' ' ')" | tee -a probe-logs/results.txt
}
for i in 1 2 3; do for v in none focused visible host; do child "quiet-mutant-$v" $v $i; done; done
touch probe-logs/run
(while [ -e probe-logs/run ]; do cmd //c start cmd //c "ping -n 2 127.0.0.1 >nul"; sleep 1; done) &
thief=$!
for i in $(seq 1 40); do pass new new $i; pass old old $i; done
for i in $(seq 1 10); do child busy-none none $i; done
for i in 1 2 3; do child busy-mutant-host host $i; done
mv probe-logs/run probe-logs/stopped
wait $thief
awk '{print $1, $3}' probe-logs/results.txt | sort | uniq -c
exit 0
