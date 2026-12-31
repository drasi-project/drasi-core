# Stage 6, step 12a: a best-effort change while data flows (UF1 to UF5), tests only

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vw/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-12a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer (`s6-6cl`) works in `lib/src/graph/engine/controller/`, `lib/tests/management/active_and_staged.rs`
  and `drasilib_unit.rs`. One (`s6-9a`) works in `lib/src/management/` and adds
  `lib/tests/management/open_change.rs` with its `mod` line in `main.rs`. One (`d82`) only reads and tries
  repairs in a copy that is not merged. You change no file of `lib/src/`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What this step is

Example: `orders` -> `big-orders` -> `email`, with the store `disk`. A host gives `big-orders` a new setting
while orders come in. The rules UF1 to UF5 say what happens to the data.

- **Today.** A best-effort change under flow works through the public API, and some tests touch it. Most have
  three components, push only before and after the change, and compare no epoch. No host can send an
  all-or-nothing change, so no switch back can be reached.
- **The design.** `lib/spec/unit_flow.qnt` joins a change of the host (`unit_change.qnt`) with the flow
  (`mcg.qnt`). Its action `follow` gives each change of a state to the flow; `begin` and `dataStep` move data.
  - UF1: the flow follows the states; the `stop` of a switch drains first.
  - UF2: a new object that keeps the data goes on; any other begins again, and its readers restart. A switch
    back follows the same answer.
  - UF3: a staged object reads and sends nothing. UF4: an update on the same object leaves the flow alone.
  - UF5: a reader in error at a change fails, as in G9. A new object that keeps the data keeps the error.
- **This step makes** tests only, of a best-effort change, which a host can send today. The tests of an
  all-or-nothing change and of a component that gets another input come in a later step.

## What is there

Read by the drafter in your tree; nothing was run. Check each statement before you build on it.

- The switch: `lib/src/graph/engine/controller/switch.rs`. `advance_build` builds the new object beside the
  old one, `advance_exchange` publishes Stopping and stops with `StopMode::Drain`, `complete_exchange`
  exchanges.
- The answer reaches the runner in `Wired::built(keeps_data)` (`controller/data_flow.rs`). With `false` the
  runner empties the component and gives its outputs a new epoch.
- Tests that already say a part. Do not write these again (`lib/tests/management/`):
  - `running_changes.rs`: `g6_uf4_a_live_setting_reaches_the_object_that_runs`,
    `g6_a_new_object_goes_on_with_the_data`, `g6_s1_a_component_that_loses_its_data_begins_again`,
    `uf5_g9_a_reader_that_loses_its_place_during_a_change_is_failed`.
  - `active_and_staged.rs`: the `u6_` tests (order of the hooks, a failed build, a retry, a newer definition).
  - `drasilib_unit.rs`: `g6_replace_gives_a_new_object_that_goes_on`,
    `b7_begin_again_empties_the_component_and_its_readers`,
    `g9_replace_keeps_the_error_of_a_lost_place_and_begin_again_ends_it`.
  - `flow_at_a_component.rs`: `f2_a_drain_processes_what_waited_and_nothing_after_it`, and the `g10_` tests.
  - Below DrasiLib, `graph-runner/tests/runner/changes.rs` has the switch and the switch back for both
    answers.
- The kit (`components/scripted/`): `keptSetting` needs a new object and keeps the data, `setting` needs one
  and loses it, `liveSetting` is taken by the running object. `Script::hold(Hook::..)` and `hold_step` stop at
  a gate. `Call::object` says which object did a step. `Keep::Count` sends a count, `Keep::Last` has starting
  data.
- Helpers: `lib/tests/management/new_data_path.rs` (`push`, `settle`, `ids`, `in_time`). The epoch and number
  of a record are read as `numbers` in `stories/host.rs` does; that module is private to the stories.

Four facts that a test must respect:
- `DrasiLib::idle` returns only when the graph is settled. While a hook is held use `wait_records`; after the
  release use `settled(revision)` and then `idle()`.
- The drain and the hooks around it have a limit of 5 s (`DEFAULT_CLEANUP_TIMEOUT`). Release a gate well
  before.
- After a switch of a source, await `Script::wait_run` before the next push, or the push can go to outputs of
  the old object and is refused (`PushError::NotRunning`).
- With a fixed `with_graph_clock` the epochs are exact: an output begins with twice the time in milliseconds,
  and each new beginning adds 2 (`graph-runner/src/world/epochs.rs`). Numbers begin at 1.

## Tasks

1. **One new file**, `lib/tests/management/change_while_data_flows.rs`, with its `mod` line in `main.rs`
   between `apply_definition` and `comes_back`. Public API of drasi-lib and the scripted kit only.
2. **One graph for all tests**, six components with a diamond: `orders` -> `big-orders` and `rush-orders`;
   both -> `all-orders` (one IN port for each) -> `email`; and `audit` on `orders`. The clock is fixed.
3. **Each test pushes before, during and after the change.** "During" is made with gates, never with a sleep.
4. **Each test says all that each reader got**: for `all-orders`, `email` and `audit` the exact list of
   (order, epoch, number) of live records, for each IN port, and the starting data apart. The order between
   the two IN ports of `all-orders` is not asserted.
5. **Each test also says what did not happen**: which components got no hook, and which kept their object.
6. **A test that fails is kept** with `#[ignore = "<the rule and the cause>"]` and reported with what each
   reader got. Nothing in the controller, the runner or the kit is repaired to make it pass.
7. **The helper for the epoch and the number of a record** is one function for all tests: move `numbers`
   from `lib/tests/management/stories/host.rs` to `lib/tests/support/` and use it from both places. No copy.

## Decided for you

- "An accepted update is complete when the exchange is done" (`choices.md`).
- "A component whose set of inputs changes gets a new object and begins again" (`choices.md`).
- At an exchange with another plan the readers "keep their object and restart completely" (`choices.md`).
- "`initialize` is called on a staged object before the switch" (`choices.md`). So UF3 forbids `start`, `run`,
  a step and a question for starting data before the switch, and not `initialize`.
- The words `replace` and `begin_again` "stay refused inside an all-or-nothing change" (`choices.md`).
- The answer about the data holds for the put-back too (unit rule 61; register, line 96).
- A reader in error stays Failed until a start request or a new beginning (G9, UF5; register, line 100).

- **The order that is lost is right** (B6, B7, A6, and the owner's three ways to start): with `bootstrap:
  none` a component that begins again takes its place at the end of its inputs. So an order that was pushed
  while it had no place never reaches it. A reader that restarts behind it and has `bootstrap: none` too
  misses that order on its other inputs as well. Test it as right, and say the rule in a comment of the test.
- **A random run found once** (not explained yet) that a component which loses its place while it gets a new
  object ends Stopped with nothing to fix. If `uf5_a_place_lost_during_a_switch_fails_only_that_reader`
  shows it, keep the test ignored and report what you saw.

## Not in this step

Any code outside the test file. A logged graph (stage 7). The hooks and states of an all-or-nothing change
(`u5_` and `u6_` tests of steps 8 to 10). The user's switch and a change of a buffer. Any change of a model.

## Tests

"Pass" at a test is what the drafter expects from reading; nothing was run. It is no promise.
- `uf1_a_switch_drains_first`: a step of `big-orders` is held at order 2 with 3 and 4 waiting; `keptSetting`
  changes; at Stopping, 5 and 6 are pushed. The old object does 2 to 4, the new one 5 and 6, and `email`
  misses nothing. UF1, G4; `stopReturnsOnlyAfterTheDrain`, `noDrainIsStuck`. Pass.
- `uf1_s1_readers_wait_during_a_switch`: `stop` of `big-orders` is held. `all-orders` and `email` stay Running
  with no hook, and wait: they also get no new order through `rush-orders` (S1, S2). `audit` gets all. After
  the release both paths follow, with no gap. UF1, P4; witness `noReaderWaitsDuringAChange`. Pass.
- `uf2_a_component_that_keeps_its_data_goes_on`: orders during the build, during `stop` and after `start`.
  Each reader has one epoch and no gap; the count goes on. `aComponentThatKeepsItsDataGoesOn`. Pass.
- `uf2_b7_a_component_that_loses_its_data_begins_again`: `setting` changes, `big-orders` has `bootstrap:
  none`, order 4 comes while `stop` is held. The new object does not get 4 and counts from 1. `all-orders`
  restarts on its own object, epoch + 2 and numbers from 1 at `email`; as it waited (S1) and has `bootstrap:
  none` too, it also misses 4 from `rush-orders`. `rush-orders` and `audit` go on with one epoch.
  `aNewObjectBeginsAgain`, `onlyANewObjectBeginsAgain`; B6, B7, A6. Pass.
- `uf2_b1_what_came_during_the_switch_is_starting_data`: the same with starting data from `orders`
  (`Keep::Last`). Order 4 is in the starting data of the new object, and `big-orders` sends no live record of
  it (a load sends nothing). B1, B2. Pass; sort the starting data before comparing.
- `uf2_a_source_that_keeps_its_data_goes_on` and `uf2_b7_a_source_that_loses_its_data_begins_again`: `orders`
  is switched. First: nobody restarts, one epoch. Second: all five others restart on their own objects. For
  `all-orders` assert a higher epoch, not + 2: no rule says how often a reader of two senders restarts when
  both begin again. Pass.
- `uf2_b7_a_component_that_keeps_its_data_restarts_behind_its_sender`: one definition changes `setting` of
  `orders` and `keptSetting` of `big-orders`; `big-orders` begins again for its sender. Witness
  `noComponentThatKeepsItsDataRestartsBehindItsSender`. Pass; the least sure of the group.
- `uf3_a_staged_object_gets_no_record`: `initialize` of the new object is held while orders flow, for
  `big-orders` and for `orders`. The new object has no `start`, `run`, step or question for starting data
  before the switch. UF3; `aComponentWithoutAnObjectHoldsNoPlace`. Pass.
- `uf3_a_staged_object_that_cannot_be_built_changes_no_record`: the build fails for good while orders flow;
  the old object goes on, one epoch, no gap at any reader. UF3, unit rule 50. Pass.
- `uf4_an_update_on_the_same_object_keeps_the_flow`: `liveSetting` of `all-orders` changes between orders. Its
  only hook is `settings_changed`; epochs and numbers go on at `email`. New beside the test of today: a
  component in the middle, and the epochs. UF4; witness `noUpdateOnTheSameObjectKeepsTheFlow`. Pass.
- `uf5_a_place_lost_during_a_switch_fails_only_that_reader`: buffer of 2 at `orders`; `big-orders` loses its
  place while stopped for `keptSetting`. It is Failed (`TooSlow`); `all-orders` and `email` stay Running and
  wait (S1), `audit` gets all; a start request ends the error and `all-orders` restarts. UF5, G9;
  `aComponentThatFailedForItsErrorStaysFailed`. Pass. Await `rush-orders` and `audit` at each push.
- `uf5_a_new_beginning_ends_the_error`: the same with `setting`. No component is Failed; `big-orders` begins
  again. UF5: "The error ends when the component begins again with a new object". Pass.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-12a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-12a/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- You change no code of `lib/src/`, so there is no unused-code list. The lint run refuses unused code in tests too.
- Once at the end: `cargo nextest run --locked -p drasi-lib --test management --no-fail-fast` (take the numbers
  before you start from one run of the same command), `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`,
  `cargo fmt -p drasi-lib -- --check`, `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib --test management -E 'test(/change_while_data_flows/)' --stress-count 20`.

## Report (final message, at most 30 lines)

For each test of the brief, one line: passes, or ignored with what each reader got and which rule that breaks. The graph and the helpers as you built them. Each statement of the brief about the code that was wrong. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
