# drasi-continuous-optimizer

The Continuous Optimizer `drasi.standard/optimization`: a declarative
mixed-integer/linear model over its current input dataset. The model
is re-solved in the background whenever inputs change. Solution, status and
scenario rows are maintained incrementally on a volatile output stream.

The solver is [`good_lp`](https://crates.io/crates/good_lp) with the pure-Rust
`microlp` backend, so the plugin needs no plugin libraries.

## Behaviour

- **Inputs.** Every input change updates a retained dataset, keyed by element
  reference. No output is emitted from the data path.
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
- **Lifecycle.** The output is volatile and owns no durable state.
  - `Pause` stops launching solves and stops publication; `Resume` catches up.
  - `Stop` abandons in-flight work; drain behaves like abort. It returns once
    every cancelled solve thread has ended (a solve stops at its next
    scenario); past the deadline it fails retryably and keeps the threads.
  - `Dispose` with erase clears everything.
- **Management.** Model updates are planned through `PluginManagement`.
  - Changing `stream` needs a `Replace` boundary.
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
| Status (`statusLabel`) | `status` | `status`, `detail`, `objective`, `objectives`, `signature`, `variables`, `constraints`, `members` |
| Scenario (`scenarioLabel`) | `scenario/<name>/<value>` | `scenario`, `property`, `value`, `status`, `feasible`, `detail`, `objectives`, `signature` |

In ids, `%` is escaped as `%25` and `/` as `%2F`.

- **Status.** One of `optimal`, `infeasible`, `unbounded`, `limit` (a time or size
  limit was reached) or `error`.
- **Solution rows.** These exist only while the latest status is `optimal`. Every
  other status retracts them.
- **`provenance`.** Present only when configured. Subscribers use it to check
  that a result was solved from the inputs they currently see, for example a
  single `Context` record carrying a version, because the inputs can arrive
  through several upstream queries at different times.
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
cargo fmt -p drasi-continuous-optimizer -- --check
cargo clippy -p drasi-continuous-optimizer --all-targets -- -D warnings
cargo test -p drasi-continuous-optimizer
cargo build -p drasi-continuous-optimizer --features dynamic-plugin --lib
```
