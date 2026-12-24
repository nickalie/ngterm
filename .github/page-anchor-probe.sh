#!/bin/bash
# The passes of the probe, each in a new process.
mkdir -p probe-logs
logs="$(cygpath -w "$PWD/probe-logs")"
m=html_overlay::webview2::native::native_tests
for i in $(seq 1 12); do
  for v in hidden hidden-no-anchor hidden-no-page shown shown-no-anchor; do
    PROBE_VARIANT=$v PROBE_LOG="$logs\\$v.log" timeout 60 "$EXE" --exact $m::focus_probe_child --ignored --nocapture \
      > "probe-logs/$v-$i.out" 2>&1 || echo "$v $i: exit $?"
  done
done
for i in $(seq 1 20); do
  PROBE_VARIANT=solo PROBE_LOG="$logs\\solo.log" timeout 90 "$EXE" --exact \
    $m::the_browser_outlives_the_last_page_in_an_isolated_process > "probe-logs/solo-$i.out" 2>&1 || echo "solo $i: exit $?"
done
cd crates/ngterm-gpui
for i in $(seq 1 6); do
  PROBE_LOG="$logs\\suite.log" timeout 400 "$EXE" > "../../probe-logs/suite-$i.out" 2>&1 || echo "suite $i: exit $?"
done
cd ../..
for f in probe-logs/*.log; do echo "$f kept=$(grep -c 'RESULT kept' "$f") lost=$(grep -c 'RESULT lost' "$f")"; done
exit 0
