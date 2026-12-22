---
worth: later
where: scripts/build-ios.sh (run_test_plan), scripts/setup-ios.sh (boot_simulator)
added: 2026-12-22
---
# a simulator that setup-ios.sh makes again boots without the keyboard preference

`run_test_plan` writes the keyboard introduction's preference before it calls `setup-ios.sh --simulator`. That script can
make the simulator again (it is gone, or its boot failed), and nothing writes the preference into the new one before its
boot. The spawn after the boot still writes it. When both tries of that spawn fail, the warning says that the simulator
keeps the preference, which is false, and the introduction can cover the keys.

Fix: write the preference in `boot_simulator` for a shut-down simulator, beside `skip_wallpaper_work`.
Each change to these scripts needs a full iOS run, so do it with the next change to them.
