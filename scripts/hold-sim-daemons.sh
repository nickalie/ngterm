#!/usr/bin/env bash
# throwaway: stops the simulator's busiest daemons that no test uses, on this runner only
set -u
names=' homed financed maild ScreenTimeAgent spotlightknowledged.updater rapportd suggestd sleepd amsengagementd itunescloudd searchd mediaanalysisd WidgetRenderer_Default STExtractionService GeneralMapsWidget CalendarWidgetExtension FitnessWidget HealthMedicationsWidgetExtension BackgroundShortcutRunner '
until ps -axo comm= | grep -q '/SpringBoard$'; do sleep 5; done
sleep 60
while :; do
  ps -axo pid=,state=,comm= | while read -r pid state comm; do
    [[ "$comm" == *RuntimeRoot* || "$comm" == *CoreSimulator* ]] || continue
    [[ "$state" != T* && "$names" == *" ${comm##*/} "* ]] || continue
    kill -STOP "$pid" 2>/dev/null && echo "$(date -u +%T) held ${comm##*/} $pid"
  done
  sleep 5
done
