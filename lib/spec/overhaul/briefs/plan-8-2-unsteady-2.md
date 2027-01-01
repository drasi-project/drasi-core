# Plan 8.2: tests that fail when the machine is busy, second part, and an error that nobody can read

STEP 8.2-unsteady-2: no test of the normal run depends on how fast the machine is, and the error of a failed start, stop
or shutdown says in one line for each component what was wrong.

The first part is done (`plan-8-2-unsteady-tests.md`). These came to light on 2027-01-01, in full runs with 30 tests at once
beside five engineers. Each of them costs every check of every step: somebody has to find out each time that it was not the
step.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Other
steps run in other copies and the texts are merged later, so change only what this page names.

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`,
and use no `nice`. One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`; `plan-8-2-unsteady-tests.md` with its list of what does not work on tokio's paused clock;
  START-HERE.md, section 6, the points about the paused clock and about load.

## The tests

1. **Limits of 100 ms on the real clock.** `big_orders_with` in `lib/tests/management/drasilib_unit.rs` gives every instance
   `constructionTimeoutMs: 100, cleanupTimeoutMs: 100`. `u4_a_provider_that_leaves_replaces_a_plan_and_costs_nothing` then
   fails in about 18 of 1,500 runs with 24 at once: its shutdown takes longer than 100 ms, and it says that a stop
   exceeded its limit. Look at every test in `lib/` and in `components/test-graph/` with a limit below 5 s on the real
   clock. One that needs a short limit, because it waits until the limit has passed, goes on the paused clock. One that does
   not need it loses it. Where neither works, the limit is long and the test says what it waits for.
2. **A test that measures time.** `larger::forty_components_come_to_rest_within_the_bound`
   (`components/test-graph/tests/test_graph/larger.rs`) asks for 10 s and took 10.2 s. What it protects is that the work
   grows with the graph and not faster. Say that without a clock: count something that the graph does (the passes of the
   controller, the calls of the scripts, the steps), or compare ten components with forty in the same run. If it can only
   be told in time, it is a benchmark (`lib/benches/`), and the test keeps what does not need the time.
3. **A real store under the default limit of 5 s.** The tests over RocksDB in `controller/tests/logged.rs`,
   `management/{opens, keeping_ends, settled, stores}.rs` and `pruning/tests.rs` have the limits of an instance: 5 s for a
   build and for a stop. On a busy disk one of them missed it in 8 of 200 runs. Give these instances limits that a busy
   disk does not reach (60 s), in the one or two helpers that make them, and say there why.
4. **Two tests that take long.** `settled::p12_b1_an_order_after_settled_arrives_when_the_store_came_late` makes 50 instances
   over RocksDB and took up to 163 s. Its two sisters make 50 instances in memory. What it looks for is an order of events:
   make that order with the gates of the scripts, so that one round shows it, and show that the test fails when the fault
   that it was made for is put back (4aecbbede has the repair). If it cannot be forced, ten rounds are enough here, and the
   random runs have the rest.

5. **A count that depends on load.** `larger_graphs::e_a_retryable_failed_creation_holds_back_only_its_dependants` counts the
   builds and got 8 in place of 7 in 13 of 100 runs with 16 at once, also before the step that met it. Find the order of
   events that gives the eighth. If the graph is right in both, the test says what must hold in both. If one build is for
   nothing, it is a finding: report it.

Each changed test: 500 runs with 24 at once, 0 failed (`repeat.py`), and it still fails when the piece that it holds is
taken away.

## The error

A shutdown that fails says this, about 15 times in one text, with the whole debug form of every component each time:

```text
instance shutdown failed: shutting down computation graph: Failed to shutdown graph '__drasi_lib_runtime__': graph shutdown
failed: stop failed: {ComponentId { uuid: 097c82b8-…, text: "097c82b8-…" }: NotCreated, ComponentId { uuid: … }: StopFailed(
ComponentFailure { phase: Stop, disposition: Retryable, cause: StopTimeout { component: ComponentId { … } }, timestamp: …
```

A person who reads it wants this:

```text
the instance did not shut down: 2 components did not stop
- orders: its `stop` took longer than 5 s
- email: its `stop` took longer than 5 s
```

6. **The text.** `LifecycleReportError`, `OperationFailures` and the contexts around them (`lib/src/graph/component/lifecycle.rs`,
   `lib/src/error.rs`, `lib/src/graph/instance.rs`, `lib/src/lib_core.rs`): one line for each component that failed, by its
   name in the definition, with its cause; no debug form, no ID where there is a name, nothing twice, and not the
   components that went well. An error does not repeat the text of its source: the source is there by `source()`. The typed
   parts stay what they are: a program reads the same as before.
   The same for a start (`PartialStart`) and for an update that failed. A test for each of the three, with the whole text.
   Look at what the log and `needs_fixing` say for the same failure: the same words.

You may change: the tests and helpers that tasks 1 to 5 name, the files of task 6, tests in `lib/tests/` for it, and
`lib/spec/overhaul/deleted-tests.tsv`. No public name changes, no model and no rules page.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `conformance` | `python3 lib/spec/conformance.py`, and twice with `NEXTEST_TEST_THREADS=40` | passed, 0 known differences, 0 not allowed |
| `changed-tests` | each changed test 500 times with 24 at once (`repeat.py`) | 0 failed |

Stop after 120 minutes of work and report where you are. The report: the list of the tests with what each one got, the
three texts before and after, the summary lines, what no test sees, and what you found and did not repair.
