# Stage 8, step 6, `trace`: the runner carries a trace from a push to each reaction

STEP 8.6-trace (the second part of O9 of the plan): a watcher can follow a push, a step and a load, run the code of the
component in a scope of its own, and give each record something that comes back at the next step.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `end-to-end`. It changes
the runner only; the spans themselves are the next step. **120 minutes.**

## Read first

- "The spans" on the page: the table, the tree of one order, and the points below it.
- `step`, `end_step` and `commits` in `graph-runner/src/work.rs`; `uncut` in `session.rs`; `push` in `side.rs`; `Ask`
  and the load in `world/load.rs`; `TaskScope` in `runner.rs`.

## What is there (read)

- The runner has no `tracing` and gets none. It knows the moments, and after a moment there is nothing to come back to.
- The watcher hears that a step begins, but the code of the component does not run inside anything that the watcher
  gives.
- The commit of a memory graph goes on in a task of its own when the step is dropped (`uncut`), so a scope that is
  around the step alone would end too early.

## Tasks

1. **Work that is followed.** The watcher of a component is asked when work begins: a push, a step, a load. Its answer
   is none, or one object that the runner keeps until that work has ended:

   ```rust
   pub trait Followed: Send + Sync {
       /// The code of the component runs in this.
       fn scope<'a>(&self, work: BoxFuture<'a, ()>) -> BoxFuture<'a, ()>;
       /// What the records that this work sends carry.
       fn trace(&self) -> Trace;
       /// The commit of this step begins. What it gives back ends with the commit.
       fn commits(&self) -> Option<Box<dyn Send>>;
       /// The work has ended like this.
       fn ends(&self, how: Ended<'_>);
   }
   pub enum Trace { None, NotSampled, Of(Arc<dyn Any + Send + Sync>) }
   ```

   The names are a proposal. The runner never looks into what `Of` has.
   - *A push*: asked in the task of the author, before the lock, so the watcher sees the context that the author's code
     has. It ends with the answer, in a logged graph too, where the answer waits for the store (L3).
   - *A step*: asked with the trace of its record, the port, whether it is a notice and whether it is late. The
     transforms of the IN port, the code of the component and the commit are inside. It ends once, also when the step is
     dropped or panics.
   - *A load*: asked once for a load, with no trace. All of its parts are inside. A load that is given up has ended.
   - `Ended` says what the page wants to show: the outcome, how many changes were sent, and for a refused push the
     reason.
2. **The record carries the trace**: one more field in `Stored`, beside the time of `end-to-end`, and by the same rule:
   a push gives it, a step hands on what its own object says, and the log does not have it. What a notice and a load
   send has the trace of that new work.
   - Example: `orders` pushes order 7. The watcher of `orders` gives `Of(a)`. `big-orders` is asked with `Of(a)` and
     gives `Of(b)`; its result carries `b`, and `email` is asked with `Of(b)`. `audit` is asked with `Of(a)`.
3. **Not sampled costs one look.** When the record says `NotSampled`, the runner asks nobody, hands the same on, and
   makes no future on the heap. Without a watcher that follows work, the field is `None` and nothing else happens.
4. **The order of things.** The object is made and dropped with no lock held. Its panic ends in the runner. What it does
   in `ends` comes after the moments of that step.
5. **`Moment::Pushed`** is made and told for each push, and nobody wants it since `counters`. A push that is followed
   tells its end already, so take the moment out, unless this step needs it.

You may change: `graph-runner/src/{watch, world, side, work, session, runner}.rs`, `graph-runner/src/world/`,
`stored_form/values.rs` and the tests there, `graph-runner/tests/runner/`, `graph-runner/benches/speed/`. Not
`graph-flow/`, not `lib/`, no model and no rules page.

## Tests

In a new file `graph-runner/tests/runner/follows.rs`. The watcher of these tests gives each work a number and writes
down who was asked with what.

| Test | Shows |
|---|---|
| `c6_one_trace_goes_from_a_push_to_each_reader` | the tree of the example, with `audit` beside `big-orders` |
| `c6_a_join_has_the_trace_of_the_record_that_caused_the_step` | two sources |
| `c10_a_notice_and_a_load_begin_without_a_trace` | both are asked with none, and what they send carries their own |
| `c6_the_code_of_a_step_runs_in_its_scope` | the component looks before and after an `await`, and in a `drop` |
| `a11_a_step_that_is_dropped_ends_once` | the component is stopped in its step: one end, undone |
| `c6_a_commit_that_outlives_its_step_ends_in_it` | the store holds the commit, and the component is stopped: the commit ends before the step does, each once |
| `f3_a_refused_push_ends_with_its_reason` | switched off, and a record that does not fit |
| `who_is_not_sampled_is_not_asked_again` | one push with `NotSampled`: no reader of the whole graph is asked |
| `l4_a_record_from_the_log_has_no_trace` | after a crash |

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-runner` | `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`. The crate is built for itself: all of this step is there | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `speed-off` | a hop and a chain without a watcher, in instructions for a record | at most 0.3 in 100 more than before this step |
| `speed-not-sampled` | the same with a watcher that answers `NotSampled` to each push, against the same watcher that is never asked | the number |
| `new-tests` | the nine, 20 times, and 400 runs of `repeat.py` for the two that drop a step | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

This is the step that I am least sure of: the scope around a step that is dropped, with its commit in another task. If
it does not fit in 120 minutes, leave `commits` out (the page has `component.commit` only in the debug profile) and say
so.
