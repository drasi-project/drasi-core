# Stage 7: a plan that comes for a component without data fails as a whole, or not at all

STEP 7-plans-repair: two faults of the runner in a logged graph. In both, a call that gives a component its plan stops
in the middle, and the graph is not as it was before the call. Both are from before the step that found them (the review
of task 0 of `stage-8-step-6-counters.md`, 2027-01-01), and both were run.

It comes before stage 7, step 16b, part 5 (`drafts/stage-7-step-16b-5.md`), which is the first to make these calls from
DrasiLib. Today only a host of the runner can make them.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`.

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.
One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`; the rules G6, LG2, LG3 and LG5 in `lib/spec/rules/computation-graph.md`.
- `graph-runner/src/world/without_a_plan.rs` (`gets_its_plan`, `gives_all_up`, `holds_something`, `begins_with_its_plan`)
  and `graph-runner/src/world/replan.rs` (`replan`, `prepares_for`, `replans`).
- What the two calls promise, in `graph-runner/src/runner.rs`, and what the flow promises about an erasure that is open,
  in `graph-flow/src/`.

The example: `email` and `audit` both read `big-orders`.

## What is wrong

**A. `gets_its_plan` gives up one reader, and then the flow refuses to say anything about the next one.** It happens with
`steps_behind: 0`, the default of a logged graph. `audit` was erased. `big-orders` has no plan, because its ports did not
fit. Its plan comes, with one more OUT port, so it begins again and each reader that had something begins again too. The
loop in `gives_all_up` asks the flow about `email`, and `email` gives up its data. Then it asks about `audit`. The flow is
in the middle of an action now and refuses. The answer of the call is `WaitsForTheStore`. By then `email` has lost its
data and its object, and `big-orders` has no plan still.

**B. `replan` of a component that was erased, when it has a port for notices.** `big-orders` has the port `due`. It was
erased, and the process ended before the store had all of it. In the next process `replan` answers `IsNotErased`, and
`big-orders` is no longer in the graph. The guard looks at the component, and not at the hidden sender of its notices. On
this path the earlier answer of the watcher is dropped while the lock is held, so a watcher that asks the runner in its
`drop` stops the graph. It does not happen when the host repeats the erase in `open_erases` first. But the documentation
of the runner asks a host for less than the documentation of the flow does.

## The rule

- **A call that is refused changes nothing.** All that can be refused is asked before the first change. Behind the line
  "nothing after this is refused" nothing can be refused, and the sentence is true.
- **What waits, waits.** An action that is open and that the store has not taken is no failure: where the runner can wait
  for it (`follows`, `leaves_for_later`), it does.
- **No code of the host runs under the lock.** That holds for what an error drops too.

## Tasks

1. Tests first, in `graph-runner/tests/`, one for each fault, and each fails before your change:
   - A, with `steps_behind: 0` and with a larger number. After the call `big-orders` has its plan, `email` begins again
     with new data, and `audit` is as it was. Then the same with a call that must be refused: the graph is as before, and
     `email` has its data.
   - B, in a second process over the same store, with and without the repeated erase. And with a watcher whose answer
     asks the runner when it is dropped.
2. Repair A: ask `holds_something` for all connections first, and give up the readers afterwards.
3. Repair B: the guard looks at the sender of the notices too. The documentation of `replan` and of the flow say the same
   about an erasure that is open. Prefer that a host need not know of it.
4. Look for the same mistake in each other call of `Runner` that can change more than one component (the exchanges, a
   removal, a sender that is back, a component that begins again). Name each one in the report, with what you read.
   Repair only what a test shows.

You may change `graph-runner/src/world/{without_a_plan, replan}.rs`, the documentation in `graph-runner/src/runner.rs`,
tests in `graph-runner/tests/`, and a sentence of documentation in `graph-flow/src/`. Never the behaviour of the flow: it
follows the models. If the repair needs that, stop and report.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-runner` | `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`, and once more with `NEXTEST_TEST_THREADS=30` | all pass |
| `new-tests` | each new test 200 times with 16 at once (`repeat.py`) | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

The report, in at most one page: what was wrong in each case, what you changed, the new tests with what they said before
the change, what you read for task 4, and what no test sees. 90 minutes.
