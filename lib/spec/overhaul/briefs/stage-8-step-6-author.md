# Stage 8, step 6, `author`: a component counts what only it knows

STEP 8.6-author (O5 of the plan): `build.metrics()` gives an author a counter, a gauge or a histogram, and its name has
the kind of the component.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `catalogue`: both
change the contracts, and come into the checkout together. It needs none of the steps on the runner. **75 minutes.**

## What is there (read)

- The door of the page is nearly there. `ScopedMetricEmitter` (`components/contracts/src/telemetry/scoped_metrics.rs`)
  has `counter`, `gauge` and `histogram` with the three arguments of the page. `ScopedMetricEmitter::current()`
  (`telemetry/plugin.rs`) gives the one of the component that is built.
- `graph_side::build` (`contract/graph_side.rs`) is the only place that makes a `Build`. The engine calls it in the
  scope of the component (read; that `current()` works there is inferred: task 1 begins with the test).
- The name of a series is `drasi.plugin.<kind>.<leaf>`. `Operations::scope` in `controller/build.rs` gives the fixed
  word `"component"` for every component. So today every author's series would be `drasi.plugin.component.…`, and two
  kinds with the same leaf and another unit would refuse each other.

The example of the page:

```rust
fn build(settings: Settings, build: &Build) -> Result<Self> {
    let rows = build.metrics().gauge("live_results", MetricUnit::Rows, "Rows of the result")?;
```

## Tasks

1. **`Build::metrics()`** in `contract/build.rs` gives a `ScopedMetricEmitter`. `graph_side::build` takes the one of the
   scope. Outside a scope, and with telemetry off, it is the one that counts nothing, so an author never asks whether
   telemetry is on. So is the one of the kit for one component (`contract/testing.rs`).
   - `MetricUnit` goes into the prelude of the contract, because the page writes it without a path. The types of the
     handles (`Counter`, `Gauge`, `Histogram`) stay in `drasi_contracts::telemetry`: an author names them for a field
     only.
2. **The kind.** `Operations::scope` gives the name of the implementation as one word: small letters, digits, `-` and
   `_`, and each other character becomes `-`. `drasi.continuous-model/query` is `drasi-continuous-model-query`, as the
   page has it.
   - The word must always be valid. A word that does not begin with a letter, or is longer than 128, or a component
     without a kind, keeps `component`. Otherwise the binding is refused, and the component cannot be built at all, also
     with telemetry off (read: `plugin_binding` is always made, and it checks the word).
   - The same word is `plugin_kind` in the spans and the log records of a component. Look at which tests say `component`
     there.
3. **The errors.**
   - A wrong name, or a name that the component registers twice with another unit, is an error for good: `big-orders` is
     Failed, the text names the series, and the graph does not try again. Today `?` makes each foreign error one that is
     tried again (`From` in `contract/error.rs`, which treats `PushError` by itself already: do the same for
     `TelemetryError`).
   - No room in the registry is no error for the author: he gets a handle that counts nothing, and the log says it once.
     Telemetry never stops a graph.
4. **A new object of the same component** registers the same series and goes on with them: a counter does not begin
   again, and a gauge is 0 until the new object sets it (read: a gauge goes to 0 when its object is retired).
5. **`requirePluginMetrics`** has nothing to check for a component of the contract: the door is always there. By
   reading, only the Host SDK enforces it, for a plugin that is loaded, and that is stage 9. Say it in the documentation
   of the setting.

You may change: `components/contracts/src/contract/{build, graph_side, error, testing}.rs` and the prelude in
`contract.rs`; the documentation in `components/contracts/src/telemetry.rs`; `controller/build.rs` (the one argument of
`plugin_binding`), `lib/src/observability/plugin_telemetry.rs` (task 3), `lib/tests/observability/`, and the tests of
the contracts. No other file of `controller/`, no plugin, not the SDK. The new public names are `Build::metrics` and
`MetricUnit` in the prelude.

## Tests

| Test | Where | Shows |
|---|---|---|
| `a_metric_of_an_author_has_the_kind_of_its_component` | `lib/tests/observability/data_flow.rs` (this step makes the file) | a small source of the test counts `orders_read` in its `run`: the series is `drasi.plugin.test-source-….orders_read` with the five labels of `orders` |
| `a_wrong_name_of_a_metric_fails_for_good` | the same | `Orders Read` as a name: Failed, not tried again, and the text has the name |
| `a_metric_of_an_author_goes_on_with_its_next_object` | the same | task 4, a counter and a gauge |
| `an_author_counts_nothing_when_telemetry_is_off` | the same | the same source runs, and the recorder is empty |
| `a_full_registry_builds_the_component` | the same | task 3 |
| `a_kind_becomes_one_word` | beside the function | the kind of the page, one with a capital letter, one that begins with a digit, one that is too long |

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-three` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-contracts --all-targets -- -D warnings` | no warning |
| `contracts-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-contracts -E 'package(drasi-contracts)'`. The contracts are built for themselves because this step changes them; it is the selection of `catalogue` | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `all-crates` | `cargo check --locked --workspace --all-targets`, once, at the end: a new name in the prelude can meet one of an author | no error |
| `contracts-docs` | `cargo test --locked --doc -p drasi-contracts --features component-contract,test-support`: the example of the page is the example of `Build::metrics` | all pass |
| `new-tests` | the six, 20 times | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

No limit of speed: nothing of it is on the path of a record until an author counts one.
