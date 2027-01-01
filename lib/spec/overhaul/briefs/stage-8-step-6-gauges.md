# Stage 8, step 6, `gauges`: what each component does, how full each buffer is, and who is behind

STEP 8.6-gauges (O6 of the plan): once a second the series 12 to 15 of the page get their values, for every component of
a graph.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `counters`. **75
minutes.**

## What is there (read)

- `Runner::ports_of(id)` gives the numbers of a component, and `DrasiLib::progress_metrics` gives them to a host. It is
  not made for this step: for the inputs of one component it goes through every connection of the graph, with the lock
  held (`World::ports_of`). With 10,000 components and 10,000 connections one round would be 100 million looks. It also
  names a reader by its name, and the series needs its id. `progress_metrics` has that price today: put it into the
  report as something that you found, and do not repair it here.
- `readers_of` in the same file goes through the readers of one port only, and knows their ids. It is also the place
  where the runner says what a reader does (`Activity`), and it looks first whether the component has failed. `flow_of`
  gives `doing` without that look.
- `Running` in `controller/data_flow.rs` has one task, `deliver`, which ends in `DataFlow::close` and when `Running` is
  dropped. `FlowView` holds `Running` weakly.
- The library for metrics has no call that ends a series. `drasi.component.info` of an old name goes to 0
  (`sync_component_names`).

## Tasks

1. **One call of the runner for this**, for example `Runner::gauges_of(id)`: what the component does, as `readers_of`
   says it; for each OUT port by its place `held` and `size`; and for each reader of that port its id, its IN port and
   how far it is behind. It looks at this component and its readers and at nothing else. About 30 lines beside
   `readers_of`.
2. **One task for a graph with metrics on** reads each component once a second, and once at the beginning. With
   telemetry off there is no task.
   - It takes the lock of the runner once for each component and not once for all: with 10,000 components the graph goes
     on between two of them.
   - It holds the graph weakly, and ends in `DataFlow::close` and with `Running`, as `deliver` does. No gauge is set
     after `close` has returned.
   - It lives in `lib/src/observability/flow.rs`; `Running::over` starts it. Its start and its end are the only
     lines in `controller/`.
3. **The values.**

   | Series | Value | Example |
   |---|---|---|
   | 12 `drasi.component.activity` | 1 for what it does, 0 for the four others | `email` waits in a step: `processing` is 1 |
   | 13 `drasi.buffer.records`, 14 `drasi.buffer.size` | `held` and `size` of each OUT port | 310 and 1000 for `orders` |
   | 15 `drasi.reader.behind` | how far each reader is behind, as `Reader::behind` of the API says it, in the series of the reader | `audit`, `port="in"`, from `orders`: 310 |

   - `Processing` is `processing`, and `WaitingForSender` is `waiting_for_sender`. A component whose `start` failed has
     not worked, so the runner may call it `stopped` (not verified): say in the report what it shows.
   - Only what has changed is set again: a graph at rest costs the reads and nothing else.
4. **What leaves.** A component, a port or a connection that is not there any more has 0 in all its gauges, once. A
   reader that lost its place has 0 in 15: the loss is in 17, and 12 says `failed`.
5. **`DrasiLib::progress_metrics`** and `component_metrics` go through every connection of the graph for each component
   (read: `metrics` in `lib/src/lib_core/api.rs` and what it calls). That is slow in a large graph. They use the call of
   task 1, and their answer stays what it is.
6. **Small things that `counters` left** (read, by its engineer and its reviewer).
   - *A hook that is cut or that panics* counts the same whether the component works or rests. A `settings_changed` that a
     stop cuts gives no call at all while `email` works, and one call `cancelled` at rest: it is `cancelled` in both, with
     its time. One that panics is an error `processing` of a step at work, and at rest only a cancelled call, and 7 gets
     nothing although the component fails: it is an error of the hook `reconfigure` in both (`OperationObservation` can look
     at `std::thread::panicking()` in its `Drop`). The same for a panic of `start` and of `stop`.
   - *A recorder that panics at a count* reaches only the panic hook of the process, each time. Nothing in the log of Drasi
     says that the numbers stand still. One line in the log at the first one.
   - That a component which has left is forgotten by the counters (`Running::forgets` calls `FlowCounters::forgets`) has no
     test.
   - The recorder is called under the lock of the component names (`sync_component_names`). No code of a host runs under a
     lock of the graph: collect first, and call after the lock is open.

You may change: `lib/src/observability/flow.rs`, `controller/data_flow.rs` (the start of the task in `Running::over`,
its end in `close` and in the `Drop` of `Running`), `graph-runner/src/runner.rs` and `world.rs` (task 1 only),
`graph-runner/tests/runner/`, `lib/tests/observability/data_flow.rs`, for task 5 `lib/src/lib_core/api.rs`, and for task 6
`lib/src/observability/`, `controller/data_flow.rs` and the place of `sync_component_names`. Nothing
else, no model and no rules page.

## Tests

In `lib/tests/observability/data_flow.rs`, on the paused clock, so that a second costs nothing.

| Test | Shows |
|---|---|
| `s7_the_activity_of_a_reader_is_a_gauge` | `hold_step` on `email`: `processing`. Then it is stopped, and then it fails: `stopped`, `failed`, and always exactly one 1 |
| `s8_a_resize_shows_in_the_gauge` | 14 of `orders` after `OutPort::resize` |
| `s7_the_counters_are_the_numbers_of_component_metrics` gets its second half | 13, 14 and 15 are `held`, `size` and `behind` of `component_metrics` while `audit` is held at 310 records |
| `s7_the_gauges_of_a_component_are_its_numbers` (new, `graph-runner/tests/runner/`) | task 1 against `ports_of` and `readers`, with two readers of one port and a component that has failed |
| `a_component_that_leaves_has_no_value_left` (new) | `audit` is removed: its 12 and 15 are 0, and nothing sets them again |
| `no_gauge_is_set_after_the_end` (new) | after `shutdown` the recorder hears nothing for ten seconds |
| `nothing_is_registered_when_telemetry_is_off` | goes on to hold: no task, no series |

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-three` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`, once. The crate is built for itself because task 1 is there | all pass |
| `while-you-work` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'binary(observability)'` | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `new-tests` | the tests of this page, 20 times with `--stress-count 20` | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

The speed: nothing is done for a record. Say in the report how long one round takes for a graph of 1,000 components at
rest, and for one of 10,000 (a test that you do not keep): the time must grow with the number of components and not
faster.
