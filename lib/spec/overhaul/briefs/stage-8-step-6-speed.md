# Stage 8, step 6, `speed`: what telemetry costs

STEP 8.6-speed (O8 of the plan): a bench through `DrasiLib` says what a record costs with telemetry off and with metrics
at the basic profile, and the numbers decide what is repaired.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `counters`. **75
minutes.**

## What is there (read)

- `graph-runner/benches/speed` measures the runner alone. `-- --watch` gives it a watcher that only counts. It cannot
  use the subscriber, which is private in `drasi-lib`.
- `drasi-lib` has one bench, `core_resource_soak`. There is no `lib/benches/speed`, which the plan names.
- From step `moments` there is the bench program of the runner of before 8.6, in the build folder.
- The traces come later. The case "one trace in 100" is added by the step `spans`.

## Tasks

1. **A bench target `flow_speed`** in `lib/benches/flow_speed/main.rs`, with its entry in `lib/Cargo.toml`. It takes the
   components and the counting allocator of the runner's bench: `parts.rs` and `count.rs`, with `#[path]`.
   - Cases, each on one thread and on four: a hop (`orders` -> `email`), a chain of three hops, and `orders` ->
     `big-orders` -> `email` with the real query (`drasi-continuous-model-query` is a dev-dependency already).
   - Each case with telemetry off, and with metrics at the basic profile.
   - The recorder counts as a real one does: an atomic number for a counter and a gauge, and a histogram with atomic
     buckets. `RecordingMetrics` of the tests takes a lock and keeps every sample: do not use it here.
   - One line for a case, as the runner's bench prints it, with the allocations for a record.
2. **Off.** The runner's bench of now against the program of before, in instructions for a record (the common part says
   how), for the hop and the chain.
   - The limit: at most 0.2 in 100 more than before, as in `moments`. `counters` adds nothing when telemetry is off.
3. **Basic.** `flow_speed` with metrics against `flow_speed` without, in turns, five times each, the middle of each. Say
   the load of the machine. A case that runs none of this code is the measure of the noise: run one beside them.
   - Example of what the answer looks like: "a hop: 1,340,000 a second off, 1,2xx,000 with metrics, so x in 100".
   - There is no limit, and two marks: what a watcher that only counts costs after `moments`, and 20 in 100 for a hop
     (Part C beside the common part, question 3).
4. **Where the time goes**, when a hop is more than 5 in 100 slower than with the watcher that only counts. Count first:
   allocations, locks, looks at the clock, handles that are asked for a record. Repair what is a mistake of `flow.rs`,
   and measure again. What would need another design is a proposal in your report, and no change.
5. **The step that reads the clock.** Say in your report how much of the price are the two looks at the clock of each
   step. They are the one part that no better code takes away.

You may change: `lib/benches/flow_speed/` (new), `lib/Cargo.toml` (the one entry), `lib/src/observability/flow.rs` (task
4), and in `graph-runner/benches/speed/` only what makes a file usable from both. Nothing else.

## Tests

None of its own: a bench has no test. What task 4 changes is held by the tests of `counters`.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`. `--all-targets` has the benches | no warning |
| `bench-lib` | `cargo bench --locked -p drasi-lib --bench flow_speed`. A release build of `drasi-lib` and all it needs: a new variant, built twice at most | the table of task 3 |
| `bench-runner` | `cargo bench --locked -p drasi-graph-runner -- "hop," chain` | the limit of task 2 |
| `data-flow-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'binary(observability)'` | all pass |

The report has the two tables, the load at each run, and one sentence for the owner: what an operator pays for metrics,
for example "a graph that does 300,000 orders a second does 2xx,000 with them".
