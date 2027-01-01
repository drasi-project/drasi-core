# Stage 8, step 6, `query`: how long a query evaluates, and how many rows it has

STEP 8.6-query (O7 of the plan): the Continuous Query gives the series 19 and 20 of the page, through the door that
every author has.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `author`, and after
`counters`, which makes the helper of the tests. **75 minutes.** The span `query.evaluate` is not here: it comes with
`spans`.

## What is there (read, in `components/continuous-models/query/src/continuous_query.rs`)

- `evaluate` is called for each change of a record, and up to 1,000 times for a notice.
- The rows are in the state of the component, in the map `rows` (`continuous_query/rows.rs`). `ChangedRows::store`
  writes the rows that a step changes. **Nobody knows how many rows there are**: a map of the state has `get`,
  `entries`, `put` and `remove`, and no count (`contract/state.rs`). The page says "one store" for series 20, and that
  is the gauge alone.
- A count that the object keeps in memory would be wrong after a step that was not committed: the component is not told.

## Tasks

1. **Series 19**, `evaluation.duration`, a histogram in seconds: one value for a step, the sum of its evaluations. A
   step without one (an empty record) has none. The clock is read twice for each call of `evaluate`, also with telemetry
   off: that is about 50 ns of a step of about 8,000 (judged: two real queries in a row did 60,800 records a second on
   one thread).
   - Example: one order through `big-orders`: one value, and it is smaller than the time of the step in series 6.
2. **Series 20**, `live_results`, a gauge of `{row}`. The number of rows is one more entry of the state, `live_rows`. A
   step that adds or takes away a row reads and writes it, in the same step as the rows. So it is right after a failed
   step, a put-back, a crash of a logged graph and a new object.
   - A row that changes its values changes no number. So most steps of a query that updates touch nothing.
   - A state that has rows and no such entry was made by an earlier build: the next step counts the rows once.
   - The gauge is set at the end of a step that changed the number, and at the first step of an object. A commit that
     fails after it leaves it wrong until the next step. Say so in the documentation of the series.
   - This is a pick for review (Part C beside the common part, question 2): the stored state of each query has one small
     entry more, also with telemetry off, because a later process can turn it on. The other choice is to leave series 20
     out. Keep its code apart from that of series 19, so that it can be taken out alone.
3. **Measure.** The case with the real query in `flow_speed` (step `speed`), or the case "two real queries" of the
   runner's bench when `speed` was not done: before and after, in instructions for a record.

You may change: `components/continuous-models/query/src/continuous_query.rs`, `continuous_query/rows.rs`, the tests of
that crate for these files, `lib/tests/observability/data_flow.rs`. Not the older half of the crate (`component.rs`,
`observations.rs`), not the contract, no model and no rules page. The crate needs no new dependency: the handles come
from the contracts.

## Tests

| Test | Where | Shows |
|---|---|---|
| `the_query_tells_its_evaluation_and_its_rows` | `lib/tests/observability/data_flow.rs`, the real query | three big orders: 19 has three values, 20 is 3. One is deleted: 20 is 2. One changes its total and stays big: 20 is still 2 |
| `a_step_that_fails_leaves_the_number_of_rows` | beside the query's own tests | the store refuses the first commit, and the same order comes again: 20 is 1 and not 2 |
| `a_query_with_rows_of_an_earlier_build_counts_them_once` | the same | a state with two rows and no `live_rows`: after one more order the entry is 3 |
| `a_group_that_becomes_empty_is_a_row_less` | the same | a query with a count for each city: the last order of a city goes, and the number falls by one |

The tests that are there look at the state of the query in some places (not verified which): one that lists all entries
changes with the new one. Say which.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-query` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query --all-targets -- -D warnings` | no warning |
| `query-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query -E 'package(drasi-continuous-model-query)'`. The query is built for itself because its own tests change | all pass |
| `while-you-work` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'binary(observability)'` | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `speed` | task 3, with telemetry off | at most 1 in 100 more for a record through the query. When it is more: task 1 reads the clock only with metrics on, and say what that needs |
| `new-tests` | the four, 20 times | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
