# Continuous model test controls

Enable `drasi-lib`'s **`test-support`** feature on a test dependency:

```toml
[dev-dependencies]
drasi-lib = { workspace = true, features = ["test-support"] }
```

`drasi_lib::test_support::ContinuousModelTestControl` gives one continuous
model an independent physical eligibility clock and an awaited output frontier,
so a test of time-dependent behaviour advances time instead of sleeping on the
wall clock. Attach it, by the continuous model's name, before building:

```rust,ignore
let check = ContinuousModelTestControl::new(epoch_ms);
let deadline = ContinuousModelTestControl::new(epoch_ms);
let lib = DrasiLib::builder()
    .with_query_factory(query_factory)
    .with_components(sources) // a ComponentBatch holding the queries' inputs
    .with_continuous_model_test_control_by_name(ComponentName::try_new("check")?, check.clone())
    .with_continuous_model_test_control_by_name(ComponentName::try_new("deadline")?, deadline.clone())
    .build().await?;
lib.add_continuous_model(check_query).await?;
lib.add_continuous_model(deadline_query).await?;
```

`test_support::BuildWithQueries::build_with_queries` builds the instance and
then declares the queries in order, in one call.

| Continuous model | How it takes its control |
|---|---|
| A Continuous Query that `DrasiLib::add_continuous_model` declares | Through the query's own scheduler and future queue |
| Any continuous model with host-owned processing, committed input progress, wakeups, continuations and an output replay reader that a graph definition or a later change adds: one built on the plugin SDK's continuous model runtime, such as the Continuous Scheduler (`drasi.continuous-model/scheduler`) | The graph hands it the control by name at each start. Its processing context's physical time (`PHYSICAL_TIME`) reads the control's time, and its wakeups come only from the control's requests |

Any other continuous model cannot take a control, including one using the
scheduled-processing service, which keeps the clock it was created with
(`PluginProcessingResource::with_scheduling_clock`): the control's requests
fail with the reason, without replacing the model's production clock or
wakeups. A snapshot reader alone does not provide the committed replay
frontier a drain requires. The Host SDK's
[generic clock tests](../../components/host-sdk/tests/scheduling/controlled.rs)
cover a minimal continuous model. The Continuous Scheduler's
[graph tests](../../components/host-sdk/tests/continuous_scheduler.rs)
attach a control to a scheduler that a graph definition declares:

```rust,ignore
let control = ContinuousModelTestControl::new(now);
let lib = DrasiLib::builder()
    .with_component_factories(plugins.factory_registry()?)
    .with_management_resources(Arc::new(resources))
    .with_continuous_model_test_control_by_name(ComponentName::try_new("scheduler")?, control.clone())
    .with_definition_yaml(definition)
    .build().await?;
```

After awaiting readiness and establishing that the continuous model has
applied its input:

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

A drain processes the continuous model's actual due work with its existing
evaluator and transaction owner, and follows the graph's existing output
forwarding and delivery-confirmation hooks: every output due at the control's
time, each confirmed before the next. A Continuous Query's drain checks its
real future queue; another continuous model's drain repeats its due processing
until nothing more is due. No extra runtime, worker, source event or synthetic
result counter is introduced.

`DrainReport` contains `physical_time_ms`, committed logical `output_sequence`,
`output_generation`, `output_persistent` and actual `publication` mode.
`output_generation` is a Continuous Query's reset generation, or another
continuous model's producer incarnation; another continuous model's
`output_sequence` is the head of its committed output journal.
Work produced/replayed by the drain has reached its immediate outgoing pipes,
and its delivery-confirmation hook has succeeded.
This does **not** establish historical delivery, outlet observation, reaction
processing or external business completion. Keep those fences separate.
Over a volatile pipe, confirmation means only that the pipe accepted the
output. To bound how far a continuous model runs ahead of a consumer that
handles its output, connect the consumer over a persistent `qos` pipe: its
capacity is the number of unhandled outputs the pipe holds.
Source/WAL admission alone is not proof that input has been processed.

The [future-notification regression](../../lib-integration-tests/tests/future_notification_dedup.rs)
is a complete example using fixed logical input timestamps, before-due/due/stale
wakes and both Tokio runtime flavors. It observes the actual reaction output
before advancing time, and separately awaits reaction receipt after a drain.
Run it with `cargo test -p lib-integration-tests --test future_notification_dedup`;
the integration-test crate enables `test-support` on its `drasi-lib` dependency.

Physical eligibility is independent of logical evaluation: a late wake at 9000
can process a Continuous Query's entry due at 3000, but `datetime.realtime()`
for that scheduled evaluation still observes 3000. Stale entries use the
evaluator's normal validation and cannot consume a newer not-yet-due
generation. Another continuous model applies its own rules to late work; the
Continuous Scheduler, for example, applies each schedule's catch-up policy.

## Lifecycle and scope

Clones share clock and request serialization. A timeout/cancelled caller does
not roll back time or cancel graph-owned work; a later request cannot move the
clock while the earlier drain is blocked. Stop preserves the production
graceful-drain contract and can time out on blocked output; it does not discard
that output or claim completion. Release deliberately blocked subscriber/storage
gates and await lifecycle cleanup, including shutdown. Controls do not introduce
force-cancellation or bypass cleanup. Processing failures are returned with their
causes, not reported as successful drains.

Controlled continuous models stay in the instance's shared `Graph`. Failure
observation is bound to the actual component generation and its immediate
peers, not unrelated components in that graph. Reconstructing or restarting a
continuous model rebinds its control through the existing graph lifecycle.

`build` refuses two controls for one continuous model name ("duplicate test
control for continuous model '…'"), a control attached a second time, to
another continuous model or another library ("a ContinuousModelTestControl
can bind to only one continuous model"), and an out-of-range starting time;
`advance_to` refuses an out-of-range time and a backward advance ("test
physical clock cannot move backwards"). A control can name a continuous
model that a later change adds: before readiness, after stop, or while no
continuous model has its name, its requests fail rather than queueing.
Stop/restart under the same name preserves the control clock. After a
stop/rename/start, the model takes the new name's control, or restores
production time and wakeups if that name has no control. This does not
reconstruct the component. Rebuilding the library requires a new control.
Controls do not change configuration hashes, component
identities, output generations, storage formats, transaction deduplication
or recovery policy.

Controls attach only through the builder. They do not add a direct component
control API or a retained-history migration API. With the feature disabled, the
control API is absent and no clock is ever attached. With it enabled but no
control attached, ordinary scheduling still uses the production UTC clock and
cadence; Tokio time pause alone does not change that clock.

Focused regressions: `cargo test --locked -p drasi-lib --test queries query_test_control`,
and for a continuous model a graph definition declares,
`cargo test --locked -p drasi-host-sdk --test scheduling controlled`, plus
`cargo test --locked -p drasi-host-sdk --test continuous_scheduler` for the
Scheduler.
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
