# The join waits one window for each record, from its arrival (rule C5)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/we/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers and a model checker work on this machine of 18 processors at the same time. Set in every
shell, before cargo: `export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `jw`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `e2` repairs the engine: `lib/src/graph/engine/`, `lib/src/management/runtime/`, `lib/tests/management/`.
- A step that puts one store under DrasiLib is being merged: `lib/src/` (nothing in `graph-flow/`, nothing
  in `graph-runner/`).
Yours: all of `graph-flow/`, and in `graph-runner/` the join (`src/world.rs`, `src/world/flow.rs`,
`src/world/idle.rs`, the words of `src/lib.rs`, `tests/runner/`). In `lib/` you change only a test whose
assertion the new rule turns around, and you name each one.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What the owner decided

Register line 105 (`lib/spec/rules/decisions.md`, his words "Take C") and rule C5 of the rules page
(`lib/spec/rules/computation-graph.md`): when another sender lags, a record waits in the join at most one
window, counted from when the record arrived. Time in which the reader itself did not work does not count:
the window then counts from when the reader works again.

The rule before it: the wait began again with each record. `left` is quiet and `right` sends steadily: each
record of `right` waited one full window, `joined` fell behind and lost its place in the buffer of `right`.

## The models are already changed in your copy. Read them first

`lib/spec/mcg.qnt` and `lib/spec/lcg.qnt` in your copy have the new rule (the main tree and the other copies
do not have it yet). You change no model. The same text is in both, in the part that they share:

- `Record` has `age`: the ticks since it was pushed, up to the window. `pushed` appends with `age: 0`.
- `World` has `worked`: for each component the ticks since its join began to work, up to the window.
  `movedOff`, `givenBack` and a restart set it to 0 (wherever `waited` is set to 0, except in `taken`).
- `joinWaits(x, r)`: the join has a record to take, a sender lags, and for EVERY record that it can take
  (`firsts`) `age < WINDOW or worked(r) < WINDOW`. So the join goes on as soon as ONE of them has been there
  for a window in which the join worked.
- `ticked`: a tick makes every record in every buffer one tick older, raises `worked` of every component that
  is `normal`, and raises `waited` as before. `canTick` is unchanged: a tick comes only while a join waits.
- The mark "window" in `taken` uses the new test. A new mark "overdue" in `ticked` and a new property
  `noRecordWaitsLongerThanItsWindow`: the join never waits when a record that it can take has been there
  for its window, in which the join worked. `theJoinWaitsItsWindowForASenderThatLags` has new words.
- Only `lcg.qnt`: `unaged` in `logged`. `disk` and the line of writes never hold an age: a record that
  comes back from `disk` has been there for no tick. `awake` sets `worked` to 0 through `givenBack`.

Read `joinWaits`, `taken`, `overdue`, `aged`, `ticked`, `givenBack`, `movedOff` in `mcg.qnt` and `logged`,
`unaged`, `awake` in `lcg.qnt` before you write code. A `diff` against the main tree,
`<work>/drasi-core/lib/spec/`,
shows every changed line. Where this brief and the model differ, the model is right: tell `main`.

## The code today

- `graph-flow/src/world.rs`: a component has `waited`; `waits_window` is false when `waited >= window`;
  `given_back` sets `waited` to 0; `join` gives ONE first connection and whether a sender lags.
- `graph-flow/src/flow.rs`: `may_take` takes when `!join.lagging || state.waited >= window`; `tick` raises
  `waited` of each join that waits; `tick_by(n)` gives each waiting join its own rest of the window, with the
  comment that a tick changes nothing that another join looks at. That comment is not true any more.
- `graph-flow/src/graph_flow.rs`: `window_left` is `window - waited`.
- `graph-flow/src/stored.rs`: `waited` is not stored.
- `graph-runner/src/world.rs`: `tick_to` gives the flow one tick for each millisecond while a join waits, and
  the plan of the next wake reads `window_left`. `graph-runner/src/world/idle.rs` reads it too.

## What to build

1. **The age of a record and the count of the join.** The flow follows the model's `joinWaits`, `taken`,
   `ticked` exactly. A record in a buffer is stored once and is never rewritten (zero copy), so do not walk
   the buffers at a tick: the world keeps one count of all ticks, and each record in a buffer keeps the count
   at its push; its age is the difference. A window is a setting of each reader in the code, so the age is
   compared with the window of the reader that asks. `worked` is a count of each component, raised by a tick
   only while the component is normal, as in the model. Choose the form that changes the fewest public types
   (`Record` is public and other crates build it: prefer a place beside the record in the buffer); say in
   the report what you chose. `waited` stays, as the model has it.
2. **`tick` and `tick_by`.** One tick is for the whole world. `tick_by(n)` is still `n` times `tick`, up to
   the first tick that would be refused because no join waits any more: the rest of a waiting join is the
   larger of `window - worked` and the smallest `window - age` over the records that it can take.
   `window_left` gives that rest. Keep `c5_many_ticks_in_one_call_are_the_same_as_one_after_the_other`
   true, and extend it to two joins that wait at once with records of different ages.
3. **The take.** `may_take` and `waits_window` follow `canTake` and `waitsWindow`. `join` must give what the
   test needs for every record in `firsts`, not for one.
4. **Not stored.** The age of a record and `worked` are not stored, in the memory store of the tests and in
   the form that `stored.rs` writes. After a start from the store every record has age 0 and every count
   is 0. A record that the store gives back is the record that was pushed: nothing about it is rewritten.
5. **The runner.** `tick_to`, the plan of the next wake and `idle.rs` keep their form; correct what
   follows from the new rest of the window, and every comment and doc sentence in `graph-flow/` and
   `graph-runner/` that says the wait begins again with each record, or that a tick is for one join. The
   table of actions in `graph-flow/src/lib.rs` names the fields that each action writes: `tick` and the
   actions that reset `worked` get it.
6. **The tests that follow the models.** Write the runs again with
   `python3 graph-flow/tests/runs/make_runs.py` (it starts Quint's simulator, not the model checker; if it
   needs a change to read the new fields, change it). `model_run.rs` gives the model `age` (up to the window
   of the example graph) and `worked`; `logged_run.rs`: `worked` joins the fields that are not stored, and
   the records of `disk` have age 0, as the model has it, with no field left out of the comparison;
   `watch.rs` gets the new test for the mark "window" and the mark "overdue"; `properties.rs` gets
   `noRecordWaitsLongerThanItsWindow` and the new words; `view.rs`, `joint_run.rs`, `random_scripts.rs`,
   `actions.rs` as they need. Every replay and every property test must pass with the new runs.
7. **The tests of the rule, by name.** In `graph-runner/tests/runner/join.rs` (window 200 ms, test clock):
   - `c5_the_join_waits_its_window_for_each_record_while_a_sender_has_none` asserts the old rule. It becomes
     `c5_records_that_arrived_together_wait_one_window_together`: three records of `right` pushed at once
     reach `joined` after one window, not after three. Say so in the report.
   - `c5_the_join_waits_for_a_sender_that_lags_and_the_earlier_record_goes_first`: correct its end.
   - New `c5_each_record_reaches_the_reader_one_window_after_it_arrived`: `left` is quiet, `right` sends
     six records 50 ms apart, and each reaches `joined` 200 ms after its push.
   - New `c5_the_window_counts_from_when_the_reader_works_again`: records of `right` wait longer than a
     window while `joined` does not work (its switch is off); when it works again it still waits one window,
     and a record of `left` that comes in that window goes first and is not late.
   - New `c5_s3_a_steady_sender_does_not_drop_a_reader_that_waits_for_a_quiet_one`: the buffer of `right`
     holds the records of one window and one more; `right` sends steadily for twenty windows; `joined`
     never loses its place and receives every record in order. Then the same with a buffer that is one
     record smaller: say in the report what happens (the rule says only that the larger one is enough).
   - `s1_s2_when_one_sender_stops_the_reader_takes_the_other_only_up_to_that_time` and
     `c5_a_tick_is_a_millisecond_and_comes_only_while_a_join_waits` must pass unchanged. If one does not,
     stop and tell `main` what it shows.
   In `graph-flow/tests/flow/rules.rs`: the plain tests of C5 follow the new rule, each named `c5_...`.
8. **Everything else that the rule reaches.** `grep -rn "window" lib/tests lib/src graph-runner/tests
   --include='*.rs' -l` finds the files; run their tests. A test that passes only by the old rule is
   changed to the new one and named in the report. No test waits by a fixed sleep of real time.

## What you do not change

No model, no rules page, no register. No new action of the data flow: the code has exactly the actions of
the models. `canTick` stays: no tick while no join waits. The delay part of a query and how the merge treats
it are not part of this step. The settings of a window keep their names and their form.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. You change no file under `lib/spec/` except `overhaul/deleted-tests.tsv`. Do not edit `plan.md`,
  `choices.md`, `status.md`, `call-sites.md` or a document for people. `lib/AGENTS.md` and the root
  `AGENTS.md`: correct each sentence that names something you changed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label jw-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/jw/`. While you work use
  `cargo check --locked -p drasi-graph-flow -p drasi-graph-runner --tests` and only the tests of the files
  you touch. If a run's wall time is more than three times its processor time and no test in it waits on its
  own limit, tell `main` at once.
- No "native", "legacy", "ordinary" in code; no "sink", "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only if this brief says so, with one
  line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never weaken a
  test: where an assertion must change, say in the report which and why.
- The crates deny unused code: remove what your change leaves without a caller.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-flow -p drasi-graph-runner -p drasi-lib --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-flow -p drasi-graph-runner -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-graph-flow -p drasi-graph-runner`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/rules.py --check`, and the new tests of
  `join.rs` twenty times: `cargo nextest run --locked -p drasi-graph-runner -E 'test(/c5_/)' --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The form you chose for the age of a record and for the count of the join, and each public type that
changed. What the smaller buffer of the last new test shows. Each test whose assertion turned around, with
the old and the new sentence. Whether `make_runs.py` changed, and how many run files it wrote again.
Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 90 minutes.
