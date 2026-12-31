# Runner: the caller wraps each task of a component

YOUR TREE IS A COPY: `<work>/.overhaul/trees/m2p/drasi-core`.
Work, build and test ONLY there, and only in the crate `drasi-graph-runner` (`graph-runner/src`,
`graph-runner/tests`). The copy has no `.git`. Build with
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/s5/drasi-core/target`
(it has everything built).

## The problem

DrasiLib gives each component a log of its own: code that runs inside the component's scope (a task-local value
that DrasiLib sets around the hooks it calls) has its lines in that log. The runner starts the tasks in which a
component's `run` and its steps execute as plain tasks (`Runner::runs` in `src/runner.rs`, and the piece of work
that cannot be cut, in `src/session.rs`), so the scope is lost and those lines reach no component's log. In
`drasi-lib` the test `the_log_of_a_component_has_the_lines_of_its_work`
(`lib/tests/management/failures_and_ends.rs`) is ignored for this reason; read it and how DrasiLib sets the scope
(`grep -rn "component_log" lib/src/observability | head`).

## What to build

One addition to `Options` (`src/lib.rs` or where it is defined): a function of the caller that wraps the future
of every task that executes code of a component, given the id of that component. With none set the runner
behaves exactly as today. Find EVERY place where code of a component runs on a task that the runner starts (the
`run` of a source, a step, the hooks the runner calls, the load of starting data, the delay part), and wrap each;
list them in the report. The runner stays free of any knowledge of logs: it knows only "wrap this future for this
component". Choose the smallest form that needs no new dependency (for example
`Arc<dyn Fn(&ComponentId, BoxFuture<'static, ()>) -> BoxFuture<'static, ()> + Send + Sync>`), and check that it
costs nothing measurable on the hop benchmark when none is set (`cargo bench --no-run` must build; one run of the
hop case before and after, three launches each, is enough).

Tests, first and failing: with a wrapper that sets a task-local value, a scripted source reads that value inside
`run`, a scripted model inside a step, and each sees its own component's id; a second component sees its own,
not the first's.

Write in the report the exact lines that `drasi-lib` needs (where its `Options` is made, in
`lib/src/graph/engine/controller/data_flow.rs`) to pass its scope, as a diff of a few lines. Do NOT edit
`lib/`: another engineer owns that file right now.

## Rules

- No change of behaviour, of the public API apart from the one addition, or of any model or rule.
- Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
  "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label rts-<what> -- <command>`.
- At the end: `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow --no-fail-fast` (399 pass
  before you), `cargo nextest run --locked -p drasi-lib --no-fail-fast` (1,691 pass and 9 skipped before you; the
  library must not notice the change), `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-runner -- --check`.

## Report (final message, at most 15 lines)

The addition as a caller writes it; every place that is wrapped; the lines for `drasi-lib`; the benchmark
numbers; the summary line of each run. Say plainly what you could not confirm.

Budget: 60 minutes.
