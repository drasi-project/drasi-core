# Managed-query test controls

Enable `drasi-lib`'s **`test-support`** feature on a test dependency:

```toml
[dev-dependencies]
drasi-lib = { workspace = true, features = ["test-support"] }
```

`drasi_lib::test_support::QueryTestControl` supplies an independent physical
eligibility clock for a query declared with `DrasiLib::add_continuous_model`
(a `QueryConfig`). Attach it, by the query's name, before building:

```rust,ignore
let check = QueryTestControl::new(epoch_ms);
let deadline = QueryTestControl::new(epoch_ms);
let lib = DrasiLib::builder()
    .with_query_factory(query_factory)
    .with_components(sources) // a ComponentBatch holding the queries' inputs
    .with_query_test_control_by_name(ComponentName::try_new("check")?, check.clone())
    .with_query_test_control_by_name(ComponentName::try_new("deadline")?, deadline.clone())
    .build().await?;
lib.add_continuous_model(check_query).await?;
lib.add_continuous_model(deadline_query).await?;
```

`test_support::BuildWithQueries::build_with_queries` builds the instance and
then declares the queries in order, in one call.

After awaiting query readiness and establishing **query-applied input** ordering:

```rust,ignore
let before = check.advance_to(due - 1, timeout).await?;
let after = check.advance_to(due, timeout).await?;
assert!(after.output_sequence > before.output_sequence);
let stale = check.wake(timeout).await?;
assert_eq!(stale.output_sequence, after.output_sequence);
```

`new(u64)` initializes an epoch-millisecond clock; `now()` reads it.
`advance_to(u64, Duration)` advances monotonically and drains currently due work.
`wake(Duration)` drains at unchanged time, including an empty/not-yet-due queue.
Both return `drasi_lib::Result<DrainReport>`.

## What completion proves

The query's own scheduler checks its future queue, processes due entries with
its evaluator and transaction owner, and hands output to the graph's output
forwarding and delivery-confirmation hooks. A control adds no runtime,
worker, source event or result counter.

`DrainReport` contains `physical_time_ms`, committed logical `output_sequence`,
`output_generation`, `output_persistent` and actual `publication` mode. Work
produced/replayed by the drain has reached its immediate outgoing pipes, and
its delivery-confirmation hook has succeeded.
This does **not** establish historical delivery, outlet observation, reaction
processing or external business completion. Keep those fences separate.
Source/WAL admission alone is not proof that query input has been processed.

The [future-notification regression](../../lib-integration-tests/tests/future_notification_dedup.rs)
is a complete example using fixed logical input timestamps, before-due/due/stale
wakes and both Tokio runtime flavors. It observes the actual reaction output
before advancing time, and separately awaits reaction receipt after a drain.
Run it with `cargo test -p lib-integration-tests --test future_notification_dedup`;
the integration-test crate enables `test-support` on its `drasi-lib` dependency.

Physical eligibility is independent of logical evaluation: a late wake at 9000
can process an entry due at 3000, but `datetime.realtime()` for that scheduled
evaluation still observes 3000. Stale entries use the evaluator's normal
validation and cannot consume a newer not-yet-due generation.

## Lifecycle and scope

Clones share clock and request serialization. A timeout/cancelled caller does
not roll back time or cancel graph-owned work; a later request cannot move the
clock while the earlier drain is blocked. Query stop preserves the production
graceful-drain contract and can time out on blocked output; it does not discard
that output or claim completion. Release deliberately blocked subscriber/storage
gates and await lifecycle cleanup, including shutdown. Controls do not introduce
force-cancellation or bypass cleanup. Processing failures are returned with their
causes, not reported as successful drains.

Configured queries stay in the instance's shared `Graph`. Failure
observation is bound to the actual query generation and its immediate peers,
not unrelated queries in that graph. Reconstructing or restarting a query
rebinds observation through the existing graph lifecycle.

`build` refuses two controls for one query name ("duplicate test control for
query '…'"), a control attached a second time, to another query or another
library ("a QueryTestControl can bind to only one query"), and an
out-of-range starting time; `advance_to` refuses an out-of-range time and a
backward advance ("test physical clock cannot move backwards"). A control
whose name matches no declared query is never connected, so its requests fail.
Before readiness or after stop, requests fail rather than queueing against an
inactive query. Stop/restart preserves the control clock. Rebuilding the
library requires a new control. Controls do not change configuration hashes,
query identities, output generations, storage formats, transaction
deduplication or recovery policy.

The feature supports builder-owned managed queries only. It does not
add a direct component control API or a retained-history migration API.
With the feature disabled, no control state or branches are compiled. With it
enabled but no control attached, ordinary scheduling still uses the production
UTC clock and cadence; Tokio time pause alone does not change that clock.

Focused regressions: `cargo test -p drasi-lib --test queries query_test_control`.
DrasiLib's own tests always build with `test-support` (its dev-dependency on
itself enables it); the module's
`production_default_scheduler_uses_wall_clock_without_test_controls` checks
that a query without a control keeps the production clock.

## Other test-support items

| Item | Use |
|---|---|
| `test_support::BuildWithQueries` | `build_with_queries(queries)`: build, then declare each `QueryConfig` with `add_continuous_model` |
| `test_support::lifecycle_contexts` | The hook contexts (`initialize()`, `start()`, `pause()`, `resume()`, `stop()`, `dispose()`, `erase()`, `apply(boundary)`) and `scope(operation)`, an operation scope without a deadline, for driving a component outside a graph |
| `test_support::results` | `ResultsView`, an application reaction holding its inputs' current results; `add`, `add_output` and `add_reaction` add reactions to an instance, and `query_snapshot`, `query_history` and `query_rows` (by name: `query_snapshot_by_name`, `query_rows_by_name`) read a query's output directly |
| `test_support::reconciliation` | `record` the steps the graph's controller executes (`Step`), with checkers in `checks` and a test `harness` |
| `management::intents` | The controller mutations a configuration change asks for, the oracle the reconciliation checks compare with |
| `DrasiLib::output_catalogue`, `graph::OutputCatalogue::new` | Read a graph's outputs directly; outside tests, results leave a graph only through a reaction |
