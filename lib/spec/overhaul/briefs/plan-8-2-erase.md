# Plan 8.2: what a component keeps outside goes when it has left, and nobody waits for that

STEP 8.2-erase: an erase is done only when an object was told so. What a new program builds only to erase it has a name
of its own, so no component of the configuration waits for it.

It comes after the joint step of 8.2-open and 8.2-name, part 1 (`plan-8-2-open-change-and-removal.md`,
`plan-8-2-name-waits.md`), from its third review (2027-01-01). The first fault below is older than that step.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Part 2a
of 8.2-name runs beside you in another copy, and the texts are merged later. It has `Operations::stay`,
`reconcile/realize.rs`, `Places::has_again` in `controller/data_flow.rs`, the retry of a `dispose` in
`controller/launch.rs` (about 693) and `not_followed` in `driver.rs`. There change only the lines that your tasks need,
and move and rename nothing.

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.
One cargo command at a time.

**First a plan** (at most 20 minutes, reading only): how each task is done, what goes, the order of the tests, and your
questions, each with your pick. Then wait for the answer.

## Read first

- `lib/spec/AGENTS.md`, all of it; the rules P2, P8, P10, P13, T3, LG3 and LG4 in `lib/spec/rules/computation-graph.md`;
  the rules 13, 16, 19, 34 and 49 in `lib/spec/rules/drasilib-as-a-unit.md`.
- `newInstance` in `lib/spec/drasilib_unit.qnt`, and U7 in its head: a new process builds the components of the
  configuration, and erases the data of each component that the configuration does not have.
- `unbuilt_erasures` and `ToErase` in `lib/src/management/runtime/update_planning.rs`, `realize`, `settle_realization` and
  the loop that calls them in `driver.rs`, `waits_for_what_is_kept`, `comes_later` and `ComesLater` in
  `lib/src/graph/engine/topology.rs`, `settle_operations` in `controller/reconcile/waits.rs`, the abort of a build in
  `controller/reconcile/execute.rs`, and the part of `controller/launch.rs` that calls `dispose` (about 660 to 700).
- `Component::build`, `Component::dispose` and `Data` in `components/contracts/src/contract/component.rs`, `Build` in
  `build.rs`, and section 1.6 of `lib/spec/overhaul/call-sites.md` with its test
  `components/contracts/tests/contract/outside_state.rs`.

The example: `orders` reads a table of a database, and the database keeps a log for it under the ID of `orders`. When
`orders` leaves the graph, `dispose(Erase)` tells the database to keep that log no longer. If nobody does, the database
keeps it for ever, and it grows.

## What is wrong

1. **An erase is written as done, and no object was told.** `orders` gets its password from a secret store that answers in
   200 ms, and the last program left the erase of `orders` open. The first pass of the new program puts `orders` beside
   the configuration, and its build begins. The next pass follows at once and cuts that build. There is no object, so
   nothing is called, and the erase is written as done. It is the same when a part that `orders` needs is not there at
   that moment, and when a person removes a component that this program has not built yet: `built_before` forgets an ID
   as soon as the graph has the node (`settle_realization`).
2. **An object that never started erases nothing.** `build` opens nothing. The example of the contract erases only
   through the database that `start` opened, and answers `Ok` without it. That happens in every program too: the switch of
   `orders` is off, so it is built and never started, and then it is removed.
3. **The configuration waits for an erase of an earlier program.** The last program left the erase of `email` open, and
   the configuration has another `email`. In the new program that one waits until the first is erased. In a logged graph
   the one who waits at the opening has no object in that program at all, also when the name is free moments later
   (`data_flow.rs`, about 682 and 1030; `p10_lg2_…` says that it is right). When a running component has the name, the
   erase waits for a later program. The model knows none of these waits.
4. **Causes are missing or wrong** (P13). The kept `email` holds the identity provider `corp` in its old form, and a new
   `audit` waits for the new form: `needs_fixing` names `audit` nowhere. A reader of a component that waits for its name is
   told to add that component, and it is accepted already. The same with the bootstrap provider `history`.
5. **A component that waits for its name at the start goes on with old rows** (ran once on 2027-01-01, no test kept). A logged
   graph; an update of `email` that loses its data is open, and `email` waits for its name when the program starts. Later it
   runs with the rows of before: it counts `[1, 2, 3]` and not `[1, 1, 2]`. When nobody waits at the opening any more
   (point 3), this should be gone: show it with a test.
6. **An update of a component without an object is complete too early** (by reading). While the graph still retries the
   clean-up of an earlier component by itself, no pass has committed and `waiting` is empty, so the update counts as carried
   out (`driver.rs`, about 1437). In a memory graph that does no harm. In a logged graph the component goes on with its old
   data. When `beginning` of step 6-C1 is there (`stage-6-what-begins-again.md`), look whether anything is left of it.

## The rule

- **What comes only to be erased is not in the graph that the host asked for.** Nobody waits for it, nobody reads it, and
  nothing of the configuration is left out because of it, at the opening and at a put-back.
- **So it has a name of its own:** the name that it had, a hyphen, and its ID (`email-<ID>`). An author keeps what is
  outside under the ID, which stays when the name changes (`Build::component_id`). A host reads this name in
  `needs_fixing`, and the retry takes it. In the program in which the component was removed it keeps its name until it
  has left, and another one waits for that name (T3), as now.
- **What the configuration has comes first.** A part that the configuration has in the same form serves both. In another
  form, or not at all, it comes beside under a name of its own. When both want the same thing outside (the folder of a
  store), the one of the configuration opens first, and the erase stays open.
- **When an erase is done:** an object was told `Erase` and answered `Ok`, or no program can have built the component. In
  every other case it is open, the next program tries again, and the log says once which component it is and why.
- **The smaller form counts** (2027-01-01, 13:10). A first form had a state machine of its own in the driver, 445 lines more
  in `lib/src`, so that no pass waits for the `dispose` of an erase and every old form of a resource gets a name of its own.
  It passed and was not taken. Now an ordinary pass takes `orders-<ID>` out, and that removal tells it `Erase`, with the
  cause and the retry that every removal has. A resource that has left the configuration too comes with it under its old
  name. When the configuration has that name in another form, the erase stays open, and the log says so.
- **What a host reads meanwhile:** `applied_revision` is the accepted one, because the configuration is in the graph, and
  the status is Changing until the erase is done or left open.
- **One way for every erase without an object** (the engineer's plan, 2027-01-01). A removal waits for no build: the build is
  cut as today, and the component leaves at once. The graph keeps one set, the components that it does not have and whose
  data can still be there. It begins with what an earlier program can have built; a component that enters the graph leaves
  it, and goes back when it leaves the graph without an object that answered `Ok` to `Erase`, if it was in the set before or
  has had an object. An erase is done when the graph has neither the component nor its ID in this set. Until then a later
  pass puts `orders-<ID>` beside the configuration, without a connection and not to be started, for as long as the graph
  retries its build by itself. The price is a second build, and the engine gets no new wait.
- **`Erase` can come to an object that has never started.** The contract says so, and an author opens then what he needs.

## Tasks

1. **Tests first**, each through the driver or the public API, and each fails before your change:
   - a secret store that answers late, with an erase that the last program left open: `dispose(Erase)` is called once, and
     only then the erase is done;
   - a part that is not there: the erase is still open, and the program after this one does it;
   - a component that this program has not built yet is removed by a person while its build runs, and while it waits for a
     part;
   - another `email` in the configuration while the erase of the first is open: it runs at once, in a memory graph and in
     a logged graph, and its data is as it was;
   - a running component has the name: the erase is done in this program;
   - the erase fails for good: `needs_fixing` names `email-<ID>` with `CleanUpFailed` and `Retry`, and the retry does it;
   - two erases that had the same name, and one whose part the configuration has in another form;
   - an all-or-nothing change whose put-back was cut by the end of the program (the erase of what the change had added).
2. **The name of its own**, and what it makes unnecessary goes: `ComesLater` with all that hands it on, the skip of a taken
   name in `unbuilt_erasures`, and the call of `waits_for_what_is_kept` in the management. In the graph that function
   stays, for a removal that is kept in this program.
3. **When an erase is done.**
4. **The contract.** One or two sentences at `Data::Erase` and `Component::dispose`; the example opens its database when it
   has none, in the test and in section 1.6 of `call-sites.md` (`python3 lib/spec/overhaul/page_examples.py --check`
   compares them); a test of the example: built, never started, `dispose(Erase)`, and the database keeps no log.
5. **The causes** of point 4: each component that waits is named, with a fix that is valid. No new public name: if it
   needs one, stop and ask.
6. **The kit**: a scripted component with such a name uses the script of the name that it had. `p10_lg2_…` and each other
   test that holds a wait of point 3 says the new rule, with its line in `lib/spec/overhaul/deleted-tests.tsv`.

You may change: `lib/src/management/runtime/`, `lib/src/graph/engine/` (the controller and `topology.rs`),
`lib/src/lib_core/api/` (task 5), the two files of the contract and the example, section 1.6 of `call-sites.md`, tests
under `lib/` and `components/contracts/tests/`, the kit (`components/test-graph/`, `lib/tests/support/`), a line of
`lib/AGENTS.md` that your change makes untrue, and `deleted-tests.tsv`. Nothing else, and never a model or a rules page.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `contract-tests` | `cargo nextest run --locked -p drasi-contracts --no-fail-fast` | all pass |
| `page` | `python3 lib/spec/overhaul/page_examples.py --check` | passes |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
| `new-tests` | each new or changed test 200 times with 16 at once (`repeat.py`) | 0 failed |

Stop and report when you meet a choice that the rules do not settle or a test that you would have to weaken. Stop after
150 minutes of work and report where you are. The report: what changed, what went, each command with the runner's summary
line, each new test with what it said before, your decisions, what no test sees, and what you found and did not repair.

**One question to answer in the report, not in the code:** a host reads nothing of an erase that waits for a later
program, only the log has it. Should it, and where would it fit in what it reads today?
