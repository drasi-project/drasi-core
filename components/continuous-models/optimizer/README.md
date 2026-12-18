# Continuous Optimizer

`drasi-continuous-model-optimizer` provides the Continuous Optimizer,
`drasi.continuous-model/optimizer`, built by `ContinuousOptimizerFactory`: a declarative
mixed-integer/linear model over its current input dataset. The model
is re-solved in the background whenever inputs change. Solution, status and
scenario rows are maintained incrementally on a volatile output stream.

The solver is [`good_lp`](https://crates.io/crates/good_lp) with the pure-Rust
`microlp` backend, so the plugin needs no system libraries. It is a volatile
continuous model with bounded bootstrap and wakeups, as the
[continuous model standard](../STANDARD.md) describes.

## Behaviour

- **Inputs.** Every input change updates a retained dataset, keyed by element
  reference. No output is emitted from the data path.
- **Starting state.** Bootstrap profile: bounded (volatile) initialization,
  used when the derived `bootstrap` setting is true. At every start the
  component discards the retained dataset and loads the current state of its
  inputs, or the records of the bootstrap provider the definition names,
  before it accepts live input. When the whole state has arrived it solves
  the loaded dataset, so a result exists without a change arriving. On a later
  start of the same object the result is compared with the rows published
  before the stop, and only the differences are emitted. Live input the
  starting state already covers is skipped. The state must end with a
  quiescent completion or with the output positions of its producers (the
  state of a query or of another volatile continuous model); a state that
  ends at a source position is refused when the connection binds, so declare
  `bootstrap: none`, or `initialState: false` on that input, to follow its
  changes only. A producer that serves no state, such as an application
  source without a bootstrap provider, leaves `bootstrap` false: the
  component then starts with the dataset it retained, empty for a new object,
  and follows changes only.
- **Debounce.** After a change, a solve is launched once `debounceMs` has passed
  without further changes, and no later than `maxDelayMs` after the first pending
  change. Rapid changes are therefore coalesced.
- **Background solve.** Each solve runs on a background thread over an immutable
  snapshot of the dataset, so the data path is never blocked. The SDK wakeup source
  delivers completed results to `on_wakeup`, which diffs them against the published
  rows and emits deletes, inserts and replaces.
- **Changes during a solve.** If inputs change while a solve is running, its main
  result is still published. Any pending scenario solves are cancelled, and a new
  solve follows.
- **Skipped solves.** A model signature (64-bit FNV-1a over all set members) is
  computed first. If it is unchanged since the last completed solve, nothing is
  re-solved or re-emitted.
- **Deterministic output.** Sets are materialized in key order, and solver output
  is cleaned of numerical noise. Tie-breaking and output identities therefore do
  not depend on input order.
- **Lifecycle.** The output is volatile and owns no durable state: there is
  no replay, and a reconstructed component solves again from its starting
  state. `out` serves the published rows as a snapshot while running.
  - `Pause` stops launching solves and stops publication; `Resume` catches up.
  - `Stop` abandons in-flight work; drain behaves like abort. It returns once
    every cancelled solve thread has ended (a solve stops at its next
    scenario); past the deadline it fails retryably and keeps the threads.
  - `Dispose` with erase clears everything.
- **Management.** Model updates are planned through `PluginManagement`.
  - Changing `stream` or `bootstrap` needs a `Replace` boundary.
  - Every other change is applied in place at a `Pause` boundary.
  - An applied update abandons the running solve and forces a fresh solve.

## Configuration

Every field, default, the model syntax (sets, variables, terms, constraints,
objectives and scenarios) and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md).

## Output rows

| Row | Id | Properties |
|---|---|---|
| Solution | `<variable>/<key parts…>` (`<variable>` for scalars) | Selected member properties, `variable`, `value` (integer for binary/integer variables) |
| Status (`statusLabel`) | `status` | `status`, `detail`, `objective`, `objectives`, `signature`, `variables`, `constraints`, `members`; `provenance` and `solution` when configured |
| Scenario (`scenarioLabel`) | `scenario/<name>/<value>` | `scenario`, `property`, `value`, `status`, `feasible`, `detail`, `objectives`, `signature` |

In ids, `%` is escaped as `%25` and `/` as `%2F`. Every row is in the
component's namespace: its ID.

- **Status.** One of `optimal`, `infeasible`, `unbounded`, `limit` (a time or size
  limit was reached) or `error`.
- **Solution rows.** These exist only while the latest status is `optimal`. Every
  other status retracts them.
- **`provenance`.** Present only when configured. Subscribers use it to check
  that a result was solved from the inputs they currently see, for example a
  single `Context` record carrying a version, because the inputs can arrive
  through several upstream queries at different times.
- **`solution`.** Present only with `statusSolution: true`: the properties of
  every solution row, as a list in row id order, and an empty list while the
  status is not `optimal`. One output carries a solve's rows and its status,
  but a subscriber takes the changes in it one at a time, so a query that
  joins the solution rows to the status row shows partial and mixed solutions
  while it reads a new result. A subscriber that acts on a whole solution
  reads this list, which changes once per result, together with the row's
  `signature` and `provenance`. The list grows with the number of solution
  rows.
- **`feasible` on scenario rows.** `true` for optimal or unbounded, `false` for
  infeasible, and null otherwise.

## Example: GPU placement

The test `gpu_lab_*` in `src/component/tests.rs` reproduces the gpu-cluster-lab
placement and resilience solver purely through configuration. It uses:

- `Gpu`, `Workload`, `Pair` and `Assignment` input rows.
- Binary `assign` variables over `pairs` expanded by replicas.
- One-GPU-per-replica, memory, compute, peak-utilization and failure-domain
  spread constraints.
- A lexicographic objective: minimize moves from the previous assignment, then
  minimize the peak.
- Worker and region loss scenarios.

## Validation

```sh
cargo fmt -p drasi-continuous-model-optimizer -- --check
cargo clippy -p drasi-continuous-model-optimizer --all-targets -- -D warnings
cargo test -p drasi-continuous-model-optimizer
cargo build -p drasi-continuous-model-optimizer --features dynamic-plugin --lib
```
