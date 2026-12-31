# Stage 6, step 12b: a change while data flows

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wb/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s6-12b`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Two engineers work under `lib/src/graph/engine/controller/` (the failures of an operation; the one
  store of a logged graph), and one in `lib/src/management/` (an object of the program in an
  all-or-nothing change). You change NO file under `lib/src/` and none of `components/`, but test helpers
  that only tests compile. A test that shows a fault stays, ignored, with a reason line that names the
  fault; the report gives the smallest case.
- The engineer of the object adds one `mod` line to `lib/tests/management/main.rs` too: add only yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


## What this step is
The running example: `orders` -> `big-orders` -> `email`. A host sends one all-or-nothing change: `big-orders`
gets a new setting, `audit` is added, `email` is removed. Orders keep coming. The graph is a memory graph,
without the store `disk`: an instance refuses `kind: logged` until stage 7, step 16.

**Today** the graph does all of this (steps 8, 9b, 10), and tests say its hooks, states and journal. None says
what each reader gets when orders come in every phase. Step 12a said that for best effort only. **This step
makes tests only;** the next stage brings the logged graph.

**The design.** DrasiLib prepares the change beside the graph (unit rule 58), applies it, keeps the old object
(54), and removes last (34). A failure, the time limit or a withdrawal puts it back (33, 52, 55). A component
keeps its data or begins again, and a switch back follows the same answer (61, UF2). A staged object is not in
the flow (UF3). Models: `unit_change.qnt` (`stage`, `beginApply`, `switchStop`, `switched`, `failsTheChange`,
`applied`, `putBack`, `timeLimit`, `withdraw`) and `unit_flow.qnt` (`follow`, `begin`, `dataStep`). LG2 ("A
new object goes on") is a rule of a logged graph; here G6 and UF2 decide.

## What is there
Paths that begin with `src/` or `tests/` are under `lib/`. All was read in the tree; nothing was run.
- `tests/management/change_while_data_flows.rs` (12a, 13 tests, best effort). Its `DEFINITION` has six
  components: `orders` feeds `big-orders`, `rush-orders` and `audit`; `all-orders` joins the two models
  through the IN ports `big` and `rush`; `email` reads `all-orders`. All have `bootstrap: none`. It has a
  fan-out, a join and a chain. Below: **the shop**.
- Its helper `Shop`: `flow` pushes and waits for `idle`; `come` pushes while a change is on and waits for
  `rush-orders` and `audit`; `change_up_to` returns the gate of a held hook; `ends_with` compares each live
  record as (what it says, epoch, number). The first epoch is `FIRST`; each new beginning adds 2.
- `tests/management/unit_change.rs`: all-or-nothing through the public API, on three components:
  `core.apply(..).all_or_nothing(limit)`, `core.withdraw(revision)`, and `core.settled(revision)`, whose
  `ended` is `ChangeEnd::Applied` or `ChangeEnd::PutBack { revision, reason }`. No test reads an epoch.
- `src/management/runtime/tests/open_change.rs` and `open_change/`: below the API.
  `Shop::is_held_in_its_apply` holds `start` of the new `big-orders`; `Kept::refuse_ends` holds an applied
  change open. The `u6_` tests of a switch back are in `src/graph/engine/controller/tests/open_change.rs`.
  Both push one order at a time and read no epoch.
- `src/graph/engine/controller/open_change.rs`: `tells_failures` looks at changed and added components only;
  `failed_before` keeps apart a failure from before the apply.
- `src/graph/engine/controller/switch.rs`: `advance_switches` takes each switch on by itself. So one changed
  component can be held in `start` while another has already switched and works.
- `components/scripted/src/`: `Script::hold(Hook)` gives a `Gate` (`entered`, `release`); `hold_step`,
  `fail_next`, `fail_step`, `push`, `wait_run`, `wait_records`, `keep(Keep::Count)`. A changed `setting` loses
  the data; `keptSetting` needs a new object that keeps it. A removed component keeps its script.
- `components/test-graph/tests/random_runs/graphs.rs`, `HIGH_RISK_CONTAINERS`: the graph of that tutorial
  (story in `lib/spec/background/tutorial-stories.md`): `k8s` -> `pod-containers`; `pod-containers` and
  `devops` -> `high-risk-containers` -> `dashboard` and `discord-alerts`. Six components, a chain, a join of
  two inputs, a fan-out. Below: **the containers**.
- `components/test-graph/tests/random_runs/findings.rs`, `uf5_a_place_lost_in_a_switch_is_told` (ignored,
  finding 12): a reader that loses its place while it gets a new object can end Stopped, with nothing to fix.

## Tasks
1. The tests are in `tests/management/`, use the public API and the scripted kit only, and share the helpers
   of 12a: no helper exists twice. The head of a file says which mode it tests.
2. Each test runs on the graph that it names. The containers are a definition with scripted components.
3. **Data at a known pace.** Before and after a change, each order is through the graph before the next
   (`Shop::flow`). While a change is open `idle` and `settled` do not return, so a test waits for the next
   record at named readers that no gate holds (`wait_records`). Orders come in each phase.
4. **A phase is held by a gate, and the test says which.** Prepared: `initialize` of the new object. In the
   switch: `stop` of the old object. Switched but still open: `start` of ANOTHER changed component that
   nothing under test reads. In the shop that is `audit` with a changed `keptSetting`: `email` still gets all.
   `rush-orders` does not fit, because `all-orders` would wait for it (S1). `Shop::come` waits for `audit`, so
   it must be able to wait for other readers.
5. **Real or paused time.** Tests that hold `stop` use real time and never sleep: under paused time a wait
   with nothing to run jumps to the next timer, and the limit of a drain and its `stop` is 5 s
   (`DEFAULT_CLEANUP_TIMEOUT`). They release the gate right after their pushes. The other gate tests do the
   same, as in 12a. Only the test of the time limit uses `start_paused`.
6. Each test says the whole list of (record, epoch, number) at each reader that it names, and who got no hook.
   Between the two inputs of a join no order is asserted.
7. No file under `src/graph/engine/` changes, and under `src/management/` only test files and test helpers.
8. A test that shows a defect stays, with `#[ignore = "<rule>: <the defect>"]`, and the report gives the
   smallest case. Each other test passes 100 times in a row.

## Decided for you
- "A put-back that is written before that [the begin of the apply] erases no data"; one written after it "says
  for each component what the change said about its data"; "a component that was not switched keeps its data"
  (choices.md, "The driver applies an open change", 1).
- "The data at a switch back follows the answer of the change, as every exchange does" (choices.md, "An open
  change in the graph", 3). UF2: "any other component begins again once more".
- "A node that waits for its change has no place in the data flow before the apply" (same item, 2). The owner,
  register line 104: "audit hasnt started doing anything so shouldnt need to restart, it has no place".
- With `bootstrap: none`, an order pushed while a component has no place never reaches it, and a reader that
  restarts behind it misses that order on its other inputs too: "tested as right", "it is the price of 'no
  starting data'" (choices.md, "A change while data flows").
- "How often a reader of two senders restarts when both begin again is not fixed by a rule: the tests say only
  'a higher epoch'" (same item). With one sender that begins again, say the exact epoch.
- S3: "A sender never waits for a reader." G9: a reader that lost its place is Failed until a start request.
  UF5: "A new object that keeps the data keeps the error too."
- A reader that lost its place in its own switch and keeps its data: "the change is put back, and the
  component is Failed with its old object too" (decisions.md, note of Claude on line 96).
- Rule 55: a component that failed before the apply does not fail the change. By `failsTheChange` in
  `unit_change.qnt`, a component that the change does not touch, or that it removes, does not fail it either.

- By main, on what the draft left open (in `choices.md` of the main tree, not in your copy): for a reader
  that is added, "after the apply, then no gap" is what a test asserts, not the first number; a reader that
  the change adds and that falls off before the change ends puts the change back (`failsTheChange`): test
  it, and keep the test ignored with the reason if it fails; holding `start` of another changed component is
  enough for the phase between the apply and its end; the tests go into a NEW file, and what they share with
  the file of 12a moves to a shared place under `lib/tests/management/support`; a reader that was Failed
  before the apply and keeps its data gets NO test (the words of rule 55 and the model's action differ, and
  that is for the owner); one line of `lib/AGENTS.md` says that no code follows `unit_flow.qnt`: correct it.

## Not in this step
Any repair. A logged graph, a crash, a new process. What the `u5_` and `u6_` tests of today say of hooks,
journal and answers. `replace` and `begin_again`: they "stay refused inside an all-or-nothing change"
(choices.md). The random runs. Any change of a model or a rule.

## Tests
"Kept" means `keptSetting`, "lost" means `setting`. Real time unless a line says otherwise.
### The change is applied (shop; `big-orders` counts)
- `u5_uf2_a_change_that_keeps_the_data_loses_no_order`: kept; `initialize`, then `stop`, then `start` of
  `audit` are held in turn. `all-orders`, `email`, `audit`: one epoch, no gap, none twice, in order; the count
  goes on. The prepared object has no `start` and no step before the switch. Rules 58, 61, UF2;
  `aComponentThatKeepsItsDataGoesOn`, `aReaderGetsEachRecordOnceAndInOrder`.
- `u5_uf2_a_change_that_loses_the_data_begins_again_once`: lost; one order comes while `stop` is held.
  `big-orders` misses it and counts from 1 in epoch `FIRST + 2`; `all-orders` and `email` restart on their own
  objects; `rush-orders` and `audit` go on. `aNewObjectBeginsAgain`, `onlyANewObjectBeginsAgain`; B7, A6.
### The change is put back
- `u5_uf2_a_put_back_before_the_apply_loses_nothing` (containers): `high-risk-containers` is changed, lost;
  `initialize` is held; withdrawn. One epoch, no gap at both reactions; no running object got a hook. Rule 58;
  `aWithdrawalPutsTheChangeBack`, `putBackErasesNoData`.
- `u5_uf2_a_switch_back_goes_on_where_the_new_object_stopped` (shop): kept; `start` of `audit` is held; a step
  of the new `big-orders` fails for good (`fail_step`). The old object does that order again, and the readers
  have one epoch and no gap. Rules 54, 55, 61, C2; `theOldObjectIsKeptWhileTheChangeIsOpen`,
  `aFailureWithTheNewSettingsPutsTheChangeBack`; witness `noComponentKeepsItsDataAtASwitchBack`.
- `u5_uf2_a_switch_back_after_lost_data_begins_again` (shop): lost; `start` of `audit` is held; withdrawn. The
  epochs of `big-orders` are `FIRST`, `+ 2`, `+ 4`; it counts from 1 again twice; the last object is the first
  one. Rule 61, UF2; witness `noComponentBeginsAgainTwiceForOneChange`.
- `u5_uf2_the_time_limit_puts_a_switch_back_under_flow` (containers, `start_paused`): `pod-containers`
  changes, kept, and `start` of its new object is held until the limit, which is under the 30 s of `in_time`.
  `high-risk-containers` waits (S1), then gets every record of both inputs, one epoch. Rules 33, 52;
  `timeLimit`, `everyChangeEnds`.
### One component is added, one is removed (no model has this with data: the tests follow the rules in words)
- `u5_g10_an_added_reader_gets_nothing_before_the_apply` (shop without `audit`): the change adds `audit` and
  removes `email`; `initialize` of `audit` is held. `audit` has no record and no `start`; no other component
  restarts. After the end its first order is one from after the apply, with a number above 1 in the present
  epoch, and from there it has no gap. Rule 57, P11, UF3, G10; `aNewNodeWaitsForItsChange`.
- `u5_g4_a_removed_reader_gets_everything_up_to_its_removal` (the same change, and `big-orders` changes, kept,
  held in `start`): `email` has every order that was through `all-orders` before the change could end. It is
  stopped once, with a drain, after `big-orders` runs. Rule 34, G4; `removalsAreLast`.
- `u5_a_put_back_takes_the_added_reader_and_keeps_the_removed_one` (containers: adds `audit` on
  `high-risk-containers`, removes `dashboard`): `start` of `audit` is held; withdrawn. `audit` is gone;
  `dashboard` got no hook and has no gap; nothing restarts. Rule 57; `noNodeWaitsForAChangeThatEnded`.
- `u5_g10_an_added_source_and_its_reader_wait_for_each_other` (shop): the change adds `returns` and a reader
  of `returns` and `orders`; `initialize` of `returns` is held. The reader gets no order before `returns` has
  its object. UF3, G10; `aPlaceIsTakenOnlyWhenEachSenderHasAnObject`.
### A slow reader (shop, a buffer of two; every push returns: S3, `aSenderNeverWaitsForAReader`)
- `u5_uf5_a_place_lost_in_the_switch_puts_the_change_back`: kept; `big-orders` is held in `stop`. The reason
  names `big-orders`; it is Failed with its old object (`TooSlow`) until a start request; then its readers
  restart. Rule 55, UF5; instance `unit_flow_reader_keeps`, witness `noPutBackForAFailure`. Write it as the
  note says; if it fails, it stays, ignored, with the reason.
- `u5_uf5_a_place_lost_in_the_switch_ends_with_lost_data`: lost. The change is applied and nothing is Failed.
- `u5_g9_a_slow_reader_with_the_new_settings_puts_the_change_back`: kept; `big-orders` has switched and is
  held in a step, and `email`, changed too, in `start` (`audit` would fall off at `orders` itself).
  `big-orders` falls off, the change is put back, and it is Failed. Rule 55.
- `u5_g9_a_reader_that_was_failed_before_the_apply_does_not_fail_the_change`: lost; the old `big-orders` is
  held in a step and falls off while `initialize` of its new object is held. The change is applied, and the
  new object begins again without the error. Rules 55, 58, UF5; `anEarlierFailureDoesNotFailTheChange`.
- `u5_g9_a_slow_reader_that_the_change_removes_does_not_fail_it`: `email` is held in a step and falls off at
  `all-orders` while the change is prepared. The change is applied and `email` leaves. `failsTheChange`.
### Best effort, left from 12a (plan.md, step 12)
- `uf2_a_component_with_another_input_begins_again_under_flow` (shop): `big-orders` also gets `returns`. The
  old object works until the switch; then as with lost data. `running_changes.rs` has no epochs. G6, B7.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-12b-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-12b/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 30 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/uf/) | test(/data_flows/)' --stress-count 30` (use the filter that fits your names). A test that fails once in those runs has shown a fault: find which, and report it; never retry it away.

## Report (final message, at most 30 lines)

First: each test that fails or is ignored, with the fault in one sentence and its smallest case. Then the list of the tests with the rule of each, in one line each. What each graph is. What you could not hold or observe through the public API. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
