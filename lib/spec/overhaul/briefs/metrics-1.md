# The counts of the new data path (S4 and S7 through the public API)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tt/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `mx1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-17` takes the keys of the older data path out of the written form: `components/contracts/src/definition*`,
  `lib/src/definition/*`, `lib/src/management/{apply,change,findings,isolation,journal,record,references}.rs`.
- `op-19` removes every way to hand an object of the older component form to the graph: `lib/src/graph/engine/*`
  (with `controller/`), `lib/src/graph/component/*`, `lib/src/graph/runtime/managed.rs`, and the tests that build such objects.
- `k1` makes `graph()` name ports, slots and resources: the graph read of `lib/src/lib_core/api*`,
  `lib/src/component_graph*`, `lib/src/graph/inspection*`, `lib/tests/management/rules_definition.rs`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

`DrasiLib::component_metrics` and `progress_metrics` are on the agreed page of the API
(`lib/spec/overhaul/call-sites.md`, the table "Read the graph"). Today they return types of the older query
engine (`ContinuousModelOutputMetricsSnapshot`, `ContinuousModelProgressMetricsSnapshot`), and since the
older query form is gone no component gives a value: `component_metrics` always answers with an error and
`progress_metrics` is empty. The new data path already keeps what the rules ask for:
`drasi_graph_runner::Runner::readers(id, port)` gives, for each reader of an OUT port, its position, its
records a second and what it is doing (`drasi_contracts::contract::Reader`, rule S7).

The rules (`lib/spec/rules/computation-graph.md`): S7 ("At run time a component can find out, for each reader
of each of its OUT ports, where the reader is in the buffer, how many records a second it processes, and
what it is doing"), S4 (the graph identifies slow readers from those values; "a reader that only waits is
not called slow"), S8, S9 (a component resizes a buffer), K1 (ports have names). The owner: an operator
must be able to see a slow reader, "because the operators may want to create a second source to connect
the slower receivers to"; DrasiLib must be "easier to program against", with one way to do a thing.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; `graph-runner/AGENTS.md` if there is one; the rules S1 to S9
and their part in section "What the models do not have" of the rules page; `graph-runner/src/{runner,world,rate}.rs`;
`components/contracts/src/contract/flow.rs` (`Reader`); `lib/src/lib_core/api.rs` (the two methods) and how
`lib/src/status.rs` gives `Problem::TooSlow`.

## The design (decided by `main`; tell `main` before you build if the code shows it cannot hold)

ONE value type for every component, whatever its role, in `drasi_lib::status` (or a module `metrics` that the
crate root gives): what the graph counts at the ports of a component. The call site:

```rust
let orders = core.component_metrics("orders").await?;       // one component
for port in &orders.outputs {                              // each OUT port, by name
    println!("{}: {} records sent, buffer {} of {}", port.name, port.sent, port.held, port.capacity);
    for reader in &port.readers {                           // S7, the same values a sender gets
        println!("  {}.{} is {} behind, {:.1} records a second, {}",
            reader.component, reader.port, reader.behind, reader.records_per_second, reader.doing);
    }
}
for port in &orders.inputs {                               // each IN port: where this component is
    println!("{} reads {}.{} at {}", port.name, port.from, port.from_port, port.position);
}
for metrics in core.progress_metrics()? { /* the same value for every component, without waiting */ }
```

- The names above are a proposal: take the words of the contract and of the rules page where they differ
  (`Reader`, `Doing` or what the contract calls it), and keep the two method names. Send `main` the final
  types as ONE code block before you write the tests, then go on without waiting.
- The values come from the runner (`readers`, the position and the size of a buffer). Add to the runner
  only a read that it lacks (for example the position of an OUT port or the number of records a buffer
  holds); add no counter that a rule does not ask for, and nothing to `graph-flow`.
- A component that is not built or does not run has an answer, not an error: its ports with no readers'
  values, or an empty list. An unknown name is the error that `component` gives.
- The two older snapshot types and everything that only they used (`lib/src/metrics/query_metrics.rs`,
  `lib_core/ops/metrics_ops` and what the unused-code list then shows) go. `lib/src/observability*` is NOT
  yours (step 26).
- `serde` for the new types like the other values of `status.rs`.

## Tests (through `DrasiLib`, with the kit `drasi-scripted-components`; see `lib/tests/management/rules_plumbing.rs`)

A new file `lib/tests/management/rules_metrics.rs`, named after the rules:
- `s7_the_counts_name_each_reader_its_place_and_what_it_does`: `orders` with readers `big-orders` and `audit`;
  after N records each reader's place and "behind" are exact (no sleep: wait on the scripts);
- `s7_a_reader_that_waits_or_is_stopped_says_so`;
- `s7_the_rate_of_a_reader_is_its_records_a_second` (with a clock the test controls, if the runner has
  one; if it has none, assert only that the rate is above zero while records flow and zero when none
  flow, and say so);
- `s4_a_slow_reader_shows_in_the_counts_before_it_falls_off` (a reader that processes and stays at the
  end of a full buffer), and that `needs_fixing` names it once it has fallen off (`Problem::TooSlow`);
- `s9_a_resize_shows_in_the_counts`;
- `k1_the_counts_of_a_component_that_does_not_run`; `progress_metrics_has_every_component`.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label mx1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/mx1/`. While you work use `cargo check --locked -p drasi-lib -p drasi-graph-runner -p drasi-contracts --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner -p drasi-contracts --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-graph-runner -p drasi-contracts --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-graph-runner -p drasi-contracts -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The final types as one code block. What the runner got. What went with the two older snapshot types. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
