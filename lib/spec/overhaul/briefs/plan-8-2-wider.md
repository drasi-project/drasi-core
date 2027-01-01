# Plan 8.2: more words for the random runs

STEP 8.2-wider: the scripts of the random runs save and apply snapshots, put another kind under a name, send
all-or-nothing changes, and stop and start the instance, and the rules are checked for each of these words.

Written by reading only. It has four parts, 8.2-wider-1, -1b, -2 and -3, one after the other, each for one worker and 90
minutes. Do only the part that you are given. Part 1 is done (166dae1e5). Part 1b came later, from the review of
8.2-engine-3b: it has its own tests and its own words as the other parts, and a wait for a port or for a provider is a
wait as the one for a sender (P5, P7): the component is Blocked, names the part, and goes on by itself when it is there.

**It runs beside the repairs of plan 8.2**, in the second working copy (line B in `status.md`): the sooner a fault is
found, the sooner it can go into a step that changes the same code. So part 1 meets faults that are known and not
repaired yet: the tasks of `plan-8-2-name-waits.md`, `plan-8-2-late-settings.md`, `plan-8-2-repairs-engine-4b.md` and
`plan-8-2-repairs-engine-3b.md`. Read their tasks first. A script that ends at one of them is no new finding: name the
task, and let `ends_with` end such a script, as for the findings that are there. Part 2 waits for 8.2-late and
8.2-engine-4b, and part 3 comes after it.

You work in `<checkout>`, which the primary names: the second working copy, with no branch of its own. You are the only
writer in it. Nothing is committed: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time. `repeat.py` and
`stress.py` are in `lib/spec/overhaul/`; the first lines of each say how they are called.

You may change the files under `components/test-graph/tests/random_runs/`, and nothing else: not `lib/`, never a
model or a rules page. By reading, the kit (`components/scripted/`, `components/test-graph/src/`) needs no change.
If it does, stop and name the line.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- All six files of the test program. The steps before change them: what is there counts, not this page.
- The rules that the tables below name: those with a letter in `lib/spec/rules/computation-graph.md`, and "unit" with a
  number in `lib/spec/rules/drasilib-as-a-unit.md`. Choice 37 is in `lib/spec/overhaul/choices.md`.
- The documentation of the calls that you send: `lib_core.rs`, `lib_core/api.rs`, `management/request.rs` in `lib/src/`.

## What is there (read, not run; the example is `orders` -> `big-orders` -> `email`)

- **No script has these words.** No line sends a snapshot, another kind, a full definition, an all-or-nothing change,
  `autoStart`, a rename or another input. The instance starts once and is shut down once. One case of the list is there:
  a reader that comes before its sender, because `change` in `script.rs` brings back what is gone in any order.
- **The replay of the unit model** (`lib/tests/management/unit_replay.rs`) has two components, no connection and no
  data. No run of it has a snapshot (`takeSnapshot` and `applySnapshot` are `NoRunYet`), and the model never brings back
  a component that is still leaving (`sendable`). All-or-nothing, and stops and starts of the instance, are in it.
- **When a snapshot meets a removal.** A later best-effort change waits until the earlier one is carried out
  (`a_second_definition_takes_its_turn_after_the_first`). So it meets a removal that is not complete only when a
  clean-up of it has failed (`lib/tests/management/answers.rs`). The runs let a `stop` fail, and never a `dispose`.
- **Another kind under a name** comes only with a full definition (`Request::replace`) or a snapshot. A partial one
  (`Request::merge`) is refused, also when it removes the name too (`Compiler::keep` in `lib/src/definition/compile.rs`,
  `without_removals` in `lib/src/management/runtime/apply.rs`).
- **No check reads the settings that an object has** (`With::Build`, `With::Settings`). A graph in which `big-orders`
  runs with its old setting, and nothing says so, passes today. Three such faults were found by reading:
  `plan-8-2-name-waits.md`, task 6, and `plan-8-2-late-settings.md`, tasks 1 and 2.

## The cut

| Part | Words | Why in this order |
|---|---|---|
| 1 | Save and apply a snapshot; a component that comes back with its ID; another kind; a full definition; a `dispose` that fails. And the check of the settings of each object, in all runs | No test has these words in a larger graph with data, the replay has none of them, and reading alone found three faults there: in the group of lines below, in `plan-8-2-name-waits.md`, task 6, and the one under "What a finding becomes". The bookkeeping is that of `change`, so it costs least |
| 1b | A component loses an OUT port and gets it back; a bootstrap provider leaves and comes back, also as another component under its name | No word of today touches them, and both hid faults: the review of 8.2-engine-3b found four by trying every way of four changes (Running without a place in the flow, Blocked for good, a change that never ends). It needs nothing of part 2 |
| 2 | An all-or-nothing change: applied, put back by a failure, by its time limit or by a withdrawal; a second change while it is open | The most code that only tests of single cases have met with data, and 8.2-late and 8.2-engine-4b have just changed it |
| 3 | A stop and a start of the instance; `autoStart: false`; a first definition that lacks components; the words `replace` and `begin_again`; a shutdown where the graph stands | The replay covers the states, and four differences are known there (below): it finds known faults first |

## The old seeds stay what they are

- `script` draws each number from the seed and a count, so one draw more changes every later line of every seed. A new
  argument therefore says which words a script has: the old ones, or those of part 1, 2 or 3, each with the words of the
  parts before it. With the old ones no draw is added: new entries of `Mood`, a longer list of edits and groups of lines
  are there only for the others. A later part adds nothing to the words of an earlier one.
- Each part has its own tests in `random_runs!`, one for each of the seven graphs, from the seed 1:
  `u8_p5_random_runs_with_snapshots_of_<graph>`, `u5_random_runs_with_all_or_nothing_of_<graph>`,
  `u1_random_runs_with_stops_of_<graph>`. Begin with 20 scripts of 60 lines, measure, and keep each test under 20 s.
  Each part has a list as `TO_REACH`, with an entry for each word below.
- **The first task of part 1**, before you touch `script.rs`: a test that pins the 60 lines of these seeds, one number
  for each (a sum over their text): 231 on Curbside Pickup, 252 and 1010 on High Risk Containers, 414 on Building
  Comfort, 1249 on Getting Started, 1079 and 1256 on Getting Started with queries. Today four lines of one are pinned.

## The lines

| Part | The line | What the run sends | How often ([a, b]: weights in `Mood`, each seed draws one; "about": in a script of 60 lines) |
|---|---|---|---|
| 1 | save | `save_snapshot("s<n>")`, a new number each time | [4, 8], about 2 |
| 1 | apply a snapshot | `Request::snapshot("s<n>")`, one of the last three. With none saved: save | [4, 10], about 3 |
| 1 | it comes back with its ID: a group of lines, no rest between | save; in half of the groups the next `stop` or `dispose` of `orders` fails (2 of 4 for good, 1 of 4 so that it can pass, 1 of 4 panics); `Remove orders`; in a third `Add orders`; in a third a push; apply that snapshot. This is the case that a reviewer found by reading: `big-orders` stayed Blocked. `every_state_has_its_cause` sees it | [3, 6], about 2; in half of them a component that has a reader |
| 1 | another kind | a new edit, `Another`: the component leaves, and one of another kind comes under its name. Its change goes as a full definition | 2 of 10 edits of a scripted component that is there |
| 1 | a full definition | the edits of a `Change`, as `Request::replace` with everything that is to be there | 1 of 4 changes |
| 1b | another port | a new edit, `Ports`: a source or a model gets its OUT ports without the one that its reader reads, or with it again. The scripted source and model have the setting `outputs` for that, and a reader that names its port (`inputs: [{ from: orders, port: out }]`) | 2 of 10 edits of a component that has a reader |
| 1b | a provider | `bootstrapProviders` has an entry for one component of the graph, which leaves and comes back as a component does, and as another one under its name | 1 of 10 edits, in the three graphs of the kit that get one |
| 2 | all or nothing | a change, a full definition or a snapshot with `.all_or_nothing(limit)`: 60 s in 6 of 10, else 1, 3 or 20 ms. In 4 of 10 the next `build`, `initialize`, `start`, `stop` or step of one of its components fails. 1 of 20 has another kind in it | [8, 16], about 4 |
| 2 | a withdrawal, or a second change | `withdraw(<its revision>)`, or any change of part 1, directly after it | 3 of 10 of them each |
| 2 | while a step is held | rest; hold the next step of `big-orders`; push; its change with 20 ms; 0 to 4 pushes; in half of them wait until `open_change()` is none (only the limit can end it now); release | 2 of 10 of them |
| 3 | the instance stops and starts | rest; `stop()`; 1 to 4 lines of any word; `start()`. After a `stop()` that failed, `stop()` again first, as its documentation says | [3, 6], about 1 |
| 3 | `autoStart: false` | in the entry of a component that comes | 1 of 4 additions |
| 3 | the first definition | lacks 1 or 2 components, which come later as any that is gone. Start it with `core().start()`: `TestGraph::start` refuses what needs fixing | half of the scripts |
| 3 | `replace`, `begin_again` | the word on a request with no new value: booked as `Kept` and as `Setting`. Only in a best-effort change: an all-or-nothing one refuses the words | 1 of 10 edits each |
| 3 | a shutdown where the graph stands | `shutdown()` in place of the repairs of `end` | the end of 1 of 3 scripts |

**Part 1 goes through what exists.** Cut `change` in three: the request; `applied`; the bookkeeping after the answer. A
snapshot and a full definition use the last two. Their edits lead from what is there to what is to be there: `Remove`;
`Add`; `Another` for one that is in both with another ID or kind, booked as `Remove` and then `Add`; else the first of
`Setting`, `Kept` and `Live` that differs, and none when the two entries (`Graph::entry`) are the same. Example: saved
with `big-orders` at `liveSetting: 0`; now it is 2 and `email` has left. The edits are `Live big-orders, Add email`.

**The other kind** is a component of the test program around the scripted one of its role, for example
`#[component("test/other")] impl Source for OtherSource` with a `ScriptedSource` inside, given with
`Setup::with_component`. It has the same settings and the script of its name, so every check stays. `TestGraph::settled`
waits for the `run` of a `test.source/scripted` only, and `Run::push` waits for the `run` itself.

**In part 2 the bookkeeping waits for the end of the change.** The request and the edits are those of part 1. The run
looks before each line and after `settles`: `configuration()` says whether the change is open (`open_change()`). When it
is not, the first entry of `configuration_changes(<its revision>)` is its put-back if it `reverses` it; else it was
applied. Applied: the bookkeeping of part 1. Put back: none of it. The comment "Later" at `Line::Change` goes.

## What the run remembers

| It keeps | Part 1 | Part 2 | Part 3 |
|---|---|---|---|
| `there`, `settings` (with the kind and `autoStart`) | as saved, or as sent | applied: the new ones. Put back: as they were | as they are |
| new: the ID of each component, now and in each snapshot | from `component_entry` when a component comes | the same, at the end | as they are |
| new: the open change, with the export, the waits and the objects from before it | | until its end | |
| `to_run` | one that comes: true, as today | one that it adds: at the end, and None when a line named it meanwhile | a stop: as it is. A start: as `autoStart` says |
| `flow` | one that comes: On (open point 1) | put back: as it was | as it is (G3) |
| `slow`, `owe_an_error` | end when it leaves, comes or gets `Setting` | put back: they end only for a `Setting` whose object has started | as they are. At the next start one in `owe_an_error` fails with it (G9) |
| `since.asked`, `moving` | each component with an edit | from the answer on what it adds or changes. What it removes: only when applied | every component |
| `since.near` | the readers of what comes or leaves | the readers of what it adds, and when applied of what it removes | |
| `since.edits`, `planned` | the edits | at the end, when applied | |
| `will_wait`, `owe_a_setting` | from the answer; see `follows_what_is_owed` below | put back: as before | as they are |
| `arms`, `panics`, `commands`, `refused`, the rows outside | they go by the name and the call: no word changes them | | |

## The checks that are there

These stay as they are, for every word: `no_buffer_is_over_its_size`, `no_reader_gets_a_refused_push`,
`no_object_is_used_after_its_end`, `the_graph_has_its_components`, `the_work_is_done`, `the_switch_is_the_users`,
`at_the_end` and `a_reader_has_the_rows_of_its_sources`. No other check may allow more than this table says.

| Part | Check | What changes, and by which rule |
|---|---|---|
| 1 | `each_record_comes_once_and_in_order` | Today a sender that has left may never send again. Example: `orders` leaves, another `orders` comes, and a snapshot brings the first one back. It may send again after the snapshot that has its ID (unit 10, 25), and then only above every epoch that this reader had from it (C9, A6) |
| 1 | `waits_for_its_name` | It compares IDs, and they are the same when `orders` comes back with its own. It waits too while the clean-up of its removal has failed and nothing was built since: the old one leaves first (P3; `plan-8-2-name-waits.md`, task 6) |
| 1 | `after_the_shutdown`, `end` | One `dispose` that succeeded, and none after it. Example: the `dispose` of `orders` fails, and a retry calls it again (P8). `end` must clear the outcomes of `Dispose` too |
| 1 | `follows_what_is_owed` | Stricter. The object for `setting: 2` of `big-orders` could not be built, and a snapshot brings back `setting: 1`, which its object has. Nothing is built, so the error of a lost place stays (UF5). Today the end of `UpdateNotBuilt` always ends it |
| 1 | `a_slow_reader_stays_failed` | Stricter. `big-orders` was too slow. After `Kept`, and after an `Add` that changes nothing, `change` forgets it. An object that keeps the data keeps the error (UF5), so both are as `Live` |
| 2 | `applied` (U2), `change` (T1) | The change gets revision 7. After the answer the revision is 7, or 8 when it is put back already (unit 22). A second change can be answered with `ChangeInProgress`, and then only that put-back can move the revision. A wrong setting is still `Refused`: a fault is told first |
| 2 | `what_waits_is_what_the_change_said` | After a put-back: what was said before the change (V1). The change removed `orders`, so it said that `big-orders` waits; now nothing waits |
| 2 | `a_new_object_goes_on` | A `Kept` that was put back has built at most one object, and the component goes on (G6, UF2) |
| 3 | `every_state_has_its_cause` | While the instance does not run: Running is wrong, and Stopped is right also for one that is to run (U1 in `drasilib_unit.qnt`) |
| 3 | `no_other_component_got_a_hook`, `a_reader_without_its_sender_is_blocked` | At a stop or a start of the instance check 10 takes the place of the first, and no reader is "left alone" for the second |
| 3 | `a_slow_reader_stays_failed` | As it is: a stop and a start of the instance end no error (G9) |

- **With part 2, a repair of the kit** (found on 2027-01-01 with strict checks; both seeds fail without any new step too).
  A component whose `stop` panicked is damaged, and after its retry it says so. The kit expects "too slow" then, when the
  component had also lost its place (S3, S5, G9; `fix` in `run.rs`). The seeds 1422 of `g7_s3_c2_random_runs_of_getting_started`
  and 1733 of `g7_s3_c2_random_runs_of_high_risk_containers`.

## The new checks

**A test for each of them, and for each stricter check above, shows that it can fail.** It makes a `Run` on a small new
`Graph` with the three names of the example, carries out the lines of the last column with `Run::line`, and finds
nothing. Then it makes one thing wrong in what the run remembers or sees (after "then"), and the check must give its
finding. So nothing in `lib/` is broken for it. A check that no such test can fail is not done.

| Part | # | What must hold | Rule | The script, then what is wrong |
|---|---|---|---|---|
| 1 | 1 | The object of each scripted component (the last one built that has no `dispose`) has the accepted settings. `Call::with` has them: those of its `Build`, then of each `SettingsChanged` that succeeded. Not for one that `needs_fixing` names with `UpdateNotBuilt`, `CreationFailed`, `UpdateRefused` or `CleanUpFailed`. In all runs, the old ones too | unit 16, 17, 50; U3 in `drasilib_unit.qnt` | `Live big-orders`, rest; then 1 more in `settings` |
| 1 | 2 | After `apply_snapshot` the export with every ID (`export_definition(ExportOptions::exact())`) is the one from the save. At the rest each component has the ID and the kind of its entry | unit 10, 24, 25 | save, `Setting big-orders`, rest; then the export of now as the saved one; apply |
| 1 | 3 | A scripted reader that no line names, or only with `Live`, and that had no cause of its own, keeps its object when its sender leaves, when it comes, and when another one takes its name | P5, UF4, choice 37 | `Remove orders`, `Add orders`, `Kept big-orders`; then the edit of `big-orders` forgotten |
| 1 | 4 | The epochs go on after a return (the first check of the table above) | C9, A6 | save, `Remove orders`, rest, `Add orders`, push, rest, apply, push; then the return forgotten |
| 1 | 5 | The object of a component that left was told `Erase`, and the old one after `Kept` was told `Keep` | P10, G6, unit 13 | `Kept big-orders`, rest; then the edit read as `Remove` |
| 2 | 6 | While it is open each other definition is refused with `ChangeInProgress`, which names its revision. After a rest none is open. One with another kind under a name is refused at `<section>.<name>.kind` and opens nothing | unit 52, 53; `choices.md`, stage 6, step 9 | hold, push, `Kept big-orders` with 60 s; then another revision remembered; `Live email` |
| 2 | 7 | Its end has its cause, and `settled` says the same end. `Withdrawn`: a `withdraw` said Ok. `TimeLimit`: the limit has passed. `Failed`: it names a component that the change adds or changes, and that one has failed since (its arm fired, its place is lost, or its name is not free). Without one of these it is applied, also when a component of it waits for its sender | unit 20, 33, 52, 55, 59; `failsTheChange` in `unit_change.qnt` | the next `build` of `big-orders` fails, `Kept big-orders`, rest; then the arm forgotten |
| 2 | 8 | A `build` or `initialize` that it asked for and that failed puts it back, also when another try could pass | unit 20, 33 | the same; then `Applied` given to the check |
| 2 | 9 | After a put-back the export is the one from before, and what it added has left. Each component that ran has its object from before, and what it would have removed got no hook. Not for one with an arm that fired or that another line names | unit 20, 22, 34, 54, 57 | hold, push, `Kept big-orders, Remove email`, withdraw, release, rest; then the new object taken for the old one |
| 3 | 10 | On a component that no other line names, a stop of the instance calls only `stop`, and a start only `start`; a creation that failed may be built again. No starting data, and no number goes back | unit 2, 3; G6 | stop, start, rest; then a `Build` more among the calls |
| 3 | 11 | While the instance does not run nothing is started, and an accepted start answers `InstanceNotRunning`. Its start makes each component "to run" as `autoStart` says | U1; `choices.md`, "A component runs only while the instance runs" | stop `email`, stop, start, rest; then `to_run` as before the start |
| 3 | 12 | The answer of a start of the instance names each component with `autoStart` that is Failed or CreationFailed, and is Ok without one | unit 4 | a step of `email` fails, rest, stop, start; then `email` taken for one that runs |
| 3 | 13 | After a shutdown anywhere each object has one `dispose` that succeeded, but for one whose clean-up failed for good | P14 | a shutdown; then a `dispose` less among the calls |

## What a finding becomes

- A small test in `findings.rs`, without a seed, on the example, with `#[ignore = "finding <n>: …"]` from 24 on, and
  `ends_with` ends a script in that state. Nothing in `lib/` is repaired. It counts only when a rule or a model says
  what is right; else it is a question for the primary. Report how many scripts end at a known finding: above 15 in
  100, that repair comes before the next part.
- By reading, one waits: after `Another orders, Live big-orders` in one change, `big-orders` begins again with a new
  object (check 3; with `Kept`, check 5). `same_inputs` compares the IDs of its senders; by choice 37 that is no change.
- These differences have an ignored test in `unit_replay.rs`. Run those first. While one fails, the runs leave its case
  out with that name, and it gets no second test. Part 1: `u4_a_change_back_leaves_a_failed_component_as_it_is`. Part 3:
  `u5_a_start_leaves_what_the_open_change_removes`, and for a stop (so a rest comes before each)
  `u1_a_stop_during_a_start_leaves_no_error`, `u1_a_stop_of_the_instance_during_a_removal_succeeds` and
  `u1_a_change_that_a_stop_of_the_instance_interrupts_is_applied`.

## Done means

| Label | Command | Must say | Today |
|---|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing | 3 s |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning | 12 s |
| `test-graph` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'package(drasi-test-graph)' --no-fail-fast` | all pass | 27 s, at most 60 s |
| `new-tests` | each new test that is no random run, 20 times (`--stress-count 20`) | all pass | 15 s |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 60 lines, 50 scripts, from the seeds 1000, 1050, 1200 and 1250, for the seven old tests | 0 failed | 7 to 15 s each, 23 s with the window; 6 minutes in all |
| `random-wide` | the same for the seven new tests of the part | 0 failed, with the known findings left out | not known |
| `conformance` | `python3 lib/spec/conformance.py`: it judges the random runs too | passed, 0 known differences, 0 not allowed | 33 s |

Build before `stress.py` (`cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-run`): it takes the
program that was built last. An old seed that fails at check 1, 3 or 5 or at a stricter one is a finding too.
Stop and report when you meet a choice that the rules do not settle, a check that you would have to weaken more than
this page says, or a warning of `timed.py`. Stop after 90 minutes of wall time and report where you are. If part 1 is
too long, "another kind" goes to part 3; in part 2 "while a step is held" is the last task. The report has the form of
`plan-8-2-answers.md`, and says how often each new word came, and which check allows more than before, by which rule.

## Not in the three parts

- **A rename** (the entry under a new name with the `id` of the component) and **another input** are possible, and need
  a step of their own: names and inputs are constants of the program (`Graph::name_of`, `reads`, `above`), and scripts
  and calls go by the name. A small test is there: `a_rename_of_a_producer_leaves_its_running_reader_as_it_is`.
- Two requests at once; a `stop` that is held (today only a step is, and then only data comes); an object that refuses
  its new setting (unit 17); another buffer or window; an absent store (plan 8.2, d); a program's object; a new process.

## Decided by the primary (2026-12-31)

1. *The switch after a return.* The switch of `email` is off, `email` is removed, and a snapshot brings it back with its
   ID. It stays off, as the models have it (`theSwitchIsTheUsers`) and as the code does (ran on 2026-12-31). Whether it is
   to run begins with its entry (`requestAdd`). The question is the owner's (`status.md`): when he answers otherwise, this
   line changes. (An earlier form said "on"; that was against the accepted model.)
2. *A change back.* `big-orders` is Failed, and the object for `setting: 2` could not be built. A snapshot brings back
   `setting: 1`, which its object has. The model leaves it Failed; DrasiLib builds a new object and starts it. The runs
   leave the case out by the name of its ignored test, unless that one passes by then. When more than 15 in 100 scripts
   end there, the repair comes before part 2.
3. *All-or-nothing, and another ID under a name.* Refused before the acceptance, as another kind is: the step 8.2-name
   does it (`plan-8-2-name-waits.md`, task 8).
4. *`apply_snapshot` never answers `RevisionConflict` to a host that named no revision* (`plan-8-2-name-waits.md`, task 9).
5. *A partial definition with another kind* stays refused, which protects the data of `email`. T1 does not list this fault:
   a line for the owner (`choices.md`).

## Not confirmed

Nothing was run or compiled. By reading only: the component of another kind; that the export after a snapshot equals the
one from the save when a component waits; that the five ignored tests still fail; that a start of the instance names a
reader that lost its place while it was stopped; the time limit of a drain in the graph with a window.
