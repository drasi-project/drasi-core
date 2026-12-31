# Old path, steps 1 and 2: the unit rules and the host API run on the new kit

Your name: `op-kit`. Your tree: `<work>/.overhaul/trees/ta/drasi-core`.
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/s4/drasi-core/target`.

Read `<work>/.overhaul/briefs/old-path-common.md` first: it is
part of this brief.

Your steps are rows 1 and 2 of section 4.1 of the survey, in that order.

- **Step 1.** The tests of DrasiLib as a unit (`lib/tests/management/drasilib_unit.rs`) and of the larger graphs
  (`larger_graphs*.rs`) run on `drasi-scripted-components` and the contract, and no longer on the old-form kit
  of `lib/tests/support/scripted.rs`. `wait_status` moves to `support/mod`.
- **Step 2.** The same for the host API: `management/{drasilib_api, apply_definition, isolated_scope, definition_compile}`,
  `queries/{builder_entries, plugin_set}`, `support/{query, definition}`. Then `support/scripted.rs` goes.

Why these first: the survey found that 126 tests of the unit rules and the host API still run on the old kit,
that P1, P9, P11, D1 and W2 to W4 have no other test, and that P7 has none at all. These tests are the
evidence that the owner will review, so they must test the path that a program really reaches.

Take care with: a script of the old kit said how each HOOK of a component ends (`initialize`, `start`, `stop`,
`dispose`, an update) and recorded every call; the scripted components on the contract say the same for the
hooks of the contract. Where a test scripts a hook that the contract does not have, find by the rules page
what the test was about (the rule in its name) and script the hook of the contract that the rule means; if no
hook of the contract can show it, that is a finding (rule 4 of the common brief), not a reason to drop the
assertion. The nine tests of `larger_graphs_dependants.rs` that are on hold stay as they are. Tests that an
earlier step marked `#[ignore]` keep their mark unless they pass now: then take it off and say so.

Budget: 150 minutes for each step. After step 1 send `main` one line (SendMessage): the counts, and the
findings so far. If step 1 takes more than 150 minutes, stop after it and report.
