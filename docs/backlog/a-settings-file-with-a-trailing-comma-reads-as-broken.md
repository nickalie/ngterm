---
worth: yes
where: crates/ngterm-core/src/persist/settings.rs
added: 2026-12-18
---
# A settings file with a trailing comma reads as broken

`SettingsStore::load` decodes `settings.json` with `serde_json`, which refuses a comma before `}` or `]`. The JSON
decoder of Foundation accepts it. Thus upstream loads `{"restoreMode": "live",}`, but ngterm reads the file as broken:
it starts with the default settings, and the next settings change replaces the other settings in the file.

Decode the file as Foundation does, and examine the other state files that upstream decodes with `JSONDecoder`. Test a
trailing comma in an object and in an array, and a file that stays invalid, for example `{"restoreMode":"live",}x`.
Found by the review of task 2141.
