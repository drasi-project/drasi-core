# Plan 8.2, repairs in the engine, step 3, part 2: a reader keeps its object each time its sender comes back

STEP 8.2-engine-3b: a stopped, a Failed and a running reader keep their object each time their sender leaves the graph
and comes back (findings 16 and 21), and two checks of the random runs are strict again.

It comes after the step 8.2-open (`plan-8-2-open-change-and-removal.md`), in a working copy of its own. Its draft is task
8 and 9 of `drafts/plan-8-2-repairs-engine-3.md`; part 1 of that draft is done.

**Other steps run at the same time in other copies, and the texts are merged later.** 8.2-name, 8.2-late and
8.2-engine-4b change `controller/event_loop.rs`, `open_change.rs`, `switch.rs`, `shutdown.rs`, `launch.rs`,
`reconcile/kept.rs`, `reconcile/realize.rs`, `lib/src/graph/engine/topology.rs`, and `driver.rs` and `update_planning.rs`
of the management. In these files change only the lines that your tasks need, move nothing and rename nothing. Put new
tests into files of their own. `data_flow.rs`, `deploy.rs`, `reconcile/preview.rs` and `update_plan.rs` are yours.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time. `repeat.py` and
`stress.py` are in `lib/spec/overhaul/`; the first lines of each say how they are called.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules P5, K2, B6, B7, G5, G6, G7 and G9 in `lib/spec/rules/computation-graph.md`, and choice 37 in
  `lib/spec/overhaul/choices.md` (a reader whose sender comes back is the same object).
- `follow`, `returns`, `has_again` and `comes_back` of `Places` and `DataFlow` in
  `lib/src/graph/engine/controller/data_flow.rs`, and the part of `controller/reconcile/preview.rs` that asks
  `has_input` and `comes_back`.

The example: `orders` -> `big-orders` -> `email`. A change removes `orders`, and a later one adds `orders` again, with
the same name and the same ports. Then the same two changes once more.

## What is there (read, and shown by the three ignored tests)

`Places::follow` forgets an input when `runner.disconnect` succeeds, and the runner refuses that only for a reader that
holds a place at its sender. After the first return a reader that is stopped or Failed holds none, and neither does one
that runs and has not begun to read, because its switch is off. So at the second leave the input goes. Then `has_input`
and `comes_back` do not find it, the preview sees another set of connections, and the reader gets a new object and
begins again, against K2.

- **16, a stopped `big-orders`**: it is built a second time. **A Failed `big-orders`**: the new object ends its failure,
  and the graph starts it. By G9 only a start of a person ends the error of a lost place.
- **21, a running `big-orders` with its switch off**: the new object cannot be built, the old one runs on, and it reads
  nothing of `orders` when the switch is on again. Nobody is told.

## Tasks

1. **The flow remembers an input while its sender is away**, also when the reader holds no place. It forgets it when the
   reader leaves the graph, gets another object, or does not name the sender any more. A reader keeps its object then:
   stopped, Failed, or running with its switch off. A Failed one keeps its failure. When the switch of a running one goes
   on, it reads what `orders` sends. What a reader does at the return of its sender stays as it is (B6, B7): it begins
   again with the object that it has.
   Look at what else counts inputs: the cause of a Blocked reader (P13 names `orders` while it is away), the metrics of a
   component (an input whose sender is away), `connected`, `asks_for`, and an all-or-nothing change that takes `orders`
   away and is put back.
2. **Take the `#[ignore]` off**: `p5_a_stopped_reader_keeps_its_object_each_time`,
   `p5_a_failed_reader_keeps_its_failure_each_time` and `g7_a_reader_with_its_old_object_reads_a_sender_that_is_back` in
   `components/test-graph/tests/random_runs/findings.rs`. The cases of 21 go back into the runs (its arm of `ends_with`).
3. **Two more ways in which a reader gets an object for nothing** (found in the steps before; each needs a test that fails
   first).
   - *A sender that is removed and added again before the graph has carried out the removal.* Both come in one pass, and
     `big-orders` is restarted twice: once by the graph, and once more by the management after the commit. Once is enough.
   - *Another component under the name of its sender, in a change that also gives the reader a live setting.* `orders` gets
     another kind, and `big-orders` gets `liveSetting: 2` in the same change. `same_inputs` (`lib/src/graph/engine/update_plan.rs`)
     compares the IDs of the senders, so it says that the inputs of `big-orders` changed, and `big-orders` begins again with a
     new object. By choice 37 its inputs are the same: the same name and the same ports. So it keeps its object and takes the
     setting.
   - *The same when the sender leaves, or comes back, in the change that gives the reader a live setting* (finding 25 of
     the wider random runs, two ignored tests in `random_runs/findings/snapshots.rs`).
   - *A reader that came while its sender was away* (finding 28, an ignored test there). `email` came while `big-orders`
     was not in the graph, and its next object could not be built. Then `big-orders` comes: `email` is Running with its old
     object, reads nothing of it, and nobody is told (G7). Here the flow has no input to remember, because there never was
     one: the sender is connected when it comes, as for every reader that waits for one.
4. **The two checks of the kit are strict again** (`checks.rs`, both marked "Finding 16"): a reader that was too slow
   stays Failed also when a sender of it comes back, and a reader that is left alone gets no new object for a sender that
   is back, also when that one was added in the same window.
5. **A reader is built whatever its sender does** (P4; found on 2027-01-01 by comparing the models with the code). The
   connection `orders` -> `big-orders` does not fit, so `big-orders` waits with that cause. `email`, which reads
   `big-orders`, is not built before that is repaired: `creation_dependencies` (`controller/dependencies.rs`) waits for a
   sender "whose own inputs failed to bind". By P4 nothing that a sender does holds a reader back: `email` is built and
   started, and waits for data. What needs fixing names only `orders` -> `big-orders`. Look at what the wait protected (a
   place in the flow for a connection to a component that has no place yet), and at a reader that is there already when
   the connection of its sender stops fitting. The test: `p4_a_reader_is_built_while_a_connection_of_its_sender_does_not_fit`.

You may change: `lib/src/graph/engine/controller/data_flow.rs`, `controller/reconcile/`, `controller/deploy.rs`,
`lib/src/graph/engine/update_plan.rs`, `controller/dependencies.rs` (task 5), `lib/src/management/runtime/`, one line
of another file of the controller that your work forces (name it), tests under `controller/tests/` and
`lib/tests/management/`, the files of the random runs, a line of `lib/AGENTS.md` that your change makes untrue, and
`lib/spec/overhaul/deleted-tests.tsv`. `controller/data_flow/logged.rs` by reading needs no change: say so if it does.
Nothing else: not `graph-runner/`, and never a model or a rules page.

## Tests

Besides the three: `p5_k2_a_reader_that_names_its_sender_no_more_forgets_it` (`orders` leaves twice, then `big-orders`
gets another input; it reads that one, and the flow keeps nothing of `orders`); the same three readers when `orders`
leaves and comes back in one all-or-nothing change that is put back; a third leave and return. Each fails before your
change, or the report says why it passes.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`--stress-count 20`) | all pass |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000 to 1950 in steps of 50, for each of the seven graphs (the checks are stricter now, so more seeds than in the steps before) | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

A seed that fails for another cause is a finding: report it with its shortest script, and do not repair it.

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a
warning of `timed.py`. Stop after 90 minutes of wall time and report where you are.

## The report

```text
STEP 8.2-engine-3b: done | not done | blocked
When the flow remembers an input, and when it forgets it: <in three lines>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```
