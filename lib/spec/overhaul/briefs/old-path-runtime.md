# Old path, steps 8 and 9: the tests of the runtime and of the facade

Your name: `op-runtime`. Your tree: `<work>/.overhaul/trees/tg/drasi-core`.
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2` (new: the first build takes some minutes).

Read `<work>/.overhaul/briefs/old-path-common.md` first: it is part of this brief.

Your steps are rows 8 and 9 of section 4.1 of the survey, in that order (both change `test_fixtures`). These
tests are inside `lib/src`.

- **Step 8.** The runtime: `lib/src/graph/runtime/tests*`, `graph/runtime/events`, `test_fixtures`. 71 tests:
  by the survey about half are deleted because a test of the new path says the same; the others run on
  component types of the contract. `lib/src/definition/compile/tests/components.rs` has contract types that
  another step made for the tests of the compiler: use them or put shared ones beside them, and do not make
  a third set.
- **Step 9.** The facade: `lib/src/lib_core/**/tests`, `observability/event_history/tests`,
  `management/{pruning, runtime}/tests`, `graph/instance`. 87 tests.

Take care with: for each deletion read both bodies and name in `deleted-tests.tsv` the test that says it. A
test about a second way on `DrasiLib` or its builder that the page of call sites does not have (section 3.1 of
the survey) is step 15: it stays, listed in your report. The tests of `definition/**` and
`management/change/tests` are another step's: 96 of them start with `older::in_this_test()` and stay.
Do not change production code: where a test cannot move without it, that is a line of your report.
Eight tests in the tree are ignored as findings (their reason starts with "finding"): leave them.

Budget: 150 minutes for each step. After step 8 send `main` one line (SendMessage): the counts, and the
findings so far. If step 8 takes more than 150 minutes, stop after it and report.
