# Compatibility audit

Run after every ZCode desktop update, before deciding whether zsm needs a
change. Steps 1-3 only read the real data directory and ZCode may stay
running. Step 4 rehearses a deletion on a snapshot copy; the real directory
is never written to.

Commands are for PowerShell; elsewhere replace `%USERPROFILE%` and `%TEMP%`.

```powershell
# 0. which ZCode is installed
powershell -File tools/audit/zcode_version.ps1

# 1. schema. Save the simple listing BEFORE the update, then diff the two:
#    every difference is a table or column ZCode added, removed or retyped
python tools/audit/schema_dump.py --simple > after.txt
python tools/audit/schema_dump.py                 # triggers, foreign keys, migrations

# 2. the shipped logic on the real data, read-only
cargo run -p zsm-core --release --example livecheck -- "%USERPROFILE%\.zcode"

# 3. data shapes, and where session data lives on disk
python tools/audit/data_probe.py
python tools/audit/disk_probe.py

# 4. backup, cascade delete, integrity check and restore, on a snapshot copy
python tools/audit/dryrun_snapshot.py make
cargo run -p zsm-core --release --example dryrun -- "%TEMP%\zsm-dryrun\data\zcode" "%TEMP%\zsm-dryrun\backups"
python tools/audit/dryrun_snapshot.py drop
```

## Reading the results

Healthy data gives: `compat ok = true`, no skipped row, no plan error, every
session-linked table `uncovered=0` in `livecheck`, and `dryrun` ending in
`RESULT: 54/54 checks passed` or so (the number depends on the data). Anything
else is worth understanding before the next release.

What needs a code change:

- A table or column that links rows to a session or task under a new name:
  extend `CHILD_TABLES` / `INDEX_TABLES` in `crates/zsm-core/src/compat.rs`
  (the compatibility check and the cascade share them) and the fixture schema
  in `tests.rs`.
- A new or changed foreign key, or a trigger that fires on `DELETE`: check the
  order in `cascade_steps`. `dryrun` compares the per-table statistics with
  the plan, which is where a foreign key taking rows along shows up.
- A new id-named location on disk: `disk::targets` in `crates/zsm-core/src/disk.rs`.
- A renamed `ZCode.exe`: the running probe matches the process name.

Additive nullable columns and triggers that fire on insert or update only
have never needed one.

## Safety

`livecheck` opens both databases read-only. `dryrun` calls the real delete
code and refuses any directory that does not carry the marker
`dryrun_snapshot.py` writes into its copy, and the real data directory even
then. The copy holds the user's real conversations - a few hundred MB, more
with the backups the rehearsal takes - so drop it when the run is over.
