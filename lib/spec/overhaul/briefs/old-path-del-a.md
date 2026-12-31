# Old path, steps 11, 12 and 13: the first three deletions

Your name: `op-del`. Your tree: `<work>/.overhaul/trees/tb/drasi-core`.
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.

Read `<work>/.overhaul/briefs/old-path-common.md` first: it is
part of this brief.

Your steps are rows 11, 12 and 13 of section 4.2 of the survey, in that order.

- **Step 11.** The time merge goes: `graph/continuous_models/time_merge*`, its line in `factories`, its slot in
  `slots.rs` and in `compatibility.rs`, with its 30 tests. The join in front of every component is in the
  runner now (C5). The page of call sites has a table of the keys that went and what stands in their place
  (`inputMerge` gives way to `reorderWindowMs`). A definition that names the kind
  `drasi.continuous-model/source-time-merge` or the setting `inputMerge` is refused, and the reason says what
  to write: if a test on the new path already checks each refusal, name it; if none does, write it.
- **Step 12.** The `retire` directive and the freeze: `management/{transitions, intents}`, `engine/retirement`,
  `FreezeRecovery`, `ProtectComponents`, and the checks in `test_support/reconciliation` that only they use.
  Before you delete `management/intents`, confirm what the survey says: that it is only a second calculation
  for a test. If a rule of the unit rules is tested only through it, the test is written on the new path first.
- **Step 13.** `graph/delivery*`, with its 32 tests.

Budget: 120 minutes for each step. After each step send `main` one line (SendMessage): lines gone, tests gone,
findings. If the three steps together pass 300 minutes, stop after the step you are in and report.
