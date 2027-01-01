# Decision 107 in the code: a request for what is already so succeeds

STEP 107-code: a start for a component that starts or runs, and a stop for a component that is at rest or not built
yet and is not to run, are answered with success. No function of the component is called, and nothing changes.

The owner decided it (`lib/spec/rules/decisions.md`, line 107, the second answer). The models and the rules page say
it: rule P9 in `lib/spec/rules/computation-graph.md`, rule 6 in `lib/spec/rules/drasilib-as-a-unit.md`, and
`component_state.qnt`. Only the code refuses such a request. Of the other three answers of line 107, the first and the
fourth are in the code already, and line 110 has replaced the third. Three more answers that are wrong today are repaired
with it.

It comes after the step 8.2-open, in a working copy of its own. **Other steps run at the same time in other copies, and
the texts are merged later.** 8.2-name, 8.2-late and 8.2-engine-4b change `controller/event_loop.rs`, `open_change.rs`,
`switch.rs`, `shutdown.rs`, `launch.rs`, `reconcile/`, `topology.rs`, and `driver.rs` and `update_planning.rs` of the
management; 8.2-wider changes the files of the random runs. In these files change only the lines that your tasks need,
move nothing and rename nothing. Put new tests into files of their own where you can. `handle_requests.rs`,
`lib/src/graph/runtime.rs`, `lib/src/status.rs` and the two functions of `lib/src/lib_core/api.rs` are yours.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- Line 107 of `lib/spec/rules/decisions.md`, and rule P9.
- The two requests for what is already so in `lib/spec/component_state.qnt`, and `validStart`, `validStop` and what is
  beside them.

The example: `orders` -> `big-orders` -> `email`.

## What each request answers

| Request | State | Answer |
|---|---|---|
| start `orders` | it runs | `Started::Running` |
| start `orders` | it starts now | what the start that goes on comes to: `Started::Running`, `Started::Waiting` or its failure. `start` is not called a second time |
| start `orders` | it stops now | refused, as today: this is not "already so". But the fix `NotNeeded` ("nothing is needed") is wrong there. It is `Start`: start it when it has stopped |
| start | a failed creation, a refused update, a failed clean-up, one that leaves | refused, as today |
| stop `email` | Stopped, Blocked, or not built yet, and it is not to run | `Ok(())` |
| stop `email` | the same, and it is to run | `Ok(())`, and it is not to run after it, as today |
| stop `email` | the same, and a start of it waits | `Ok(())`, as since 8.2-answers: it takes the start back |
| stop `email` | Failed | as today: a stop ends the error (P3) |
| stop | a failed creation, one that leaves | refused, as today |
| retry `orders` | it has no failure | refused with `NotNeeded`, as today: rule P9 names only the start and the stop |

A request for what is already so changes nothing that a host can read: no revision, no log line, no event, no new
`to_run`, no end of an error.

## Three more answers

Each was found in the steps before, and each needs a test that fails first.

1. **A start of a component that leaves meanwhile.** Two moments say `Internal`, where every other one says `NotFound`.
   A person starts `orders` while it is being removed: the start waits until `orders` has left, and then answers
   `Internal(… obsolete component generation …)`. And a panic damaged `big-orders`, so its start builds a new object
   first; a change removes `big-orders` during that build, and the start answers `Internal(… unknown component …)`.
   Both are `NotFound`.
2. **`apply_snapshot` without a revision.** The host names no revision. `DrasiLib::carry_out` (`lib/src/lib_core/api.rs`)
   reads the revision of now and sends it as the expected one, so a change that comes in between gives this host a
   `RevisionConflict` that he did not ask for. A request that names no revision is never refused for one.
3. **`apply_snapshot` and a store that fails.** The same function answers `NotFound` for every error of reading the
   snapshot. It is `NotFound` only when there is no such snapshot, and the error of the store otherwise.

## Where

- `DrasiLib::start_component` and `stop_component` in `lib/src/lib_core/api.rs`, with their documentation; `refusal`
  there picks the fix.
- `GraphRuntime::stop_component` (`rests`) and `start_again` in `lib/src/graph/runtime.rs`.
- `HandleRequest::validate` (`stops_nothing`) in `lib/src/graph/engine/controller/handle_requests.rs`.
- `Fix::NotNeeded` in `lib/src/status.rs`: its documentation, when only a retry gives it.
- The lines of `lib/AGENTS.md` that say that such a request is refused.
- Every other caller of these requests: find each one. A path that counts on the refusal is a finding.

## Tests

- Turn the tests that assert the refusal, and say in the name what holds now:
  `a_stop_of_a_stopped_component_is_refused` (`lib/tests/lifecycle/component_object_lifecycle.rs`), the end of
  `start_and_stop_one_component_by_name` (`lib/tests/management/drasilib_api.rs`). A renamed test gets its line in
  `lib/spec/overhaul/deleted-tests.tsv`.
- `a_start_while_the_component_stops_is_refused` (the same file) and
  `a_start_and_a_stop_of_a_component_during_a_change` (`lib/tests/management/during_a_change.rs`) stay, with the fix
  `Start`.
- New, only where nothing shows it yet: a start during a start (hold `start`: one call, and both answers are the
  same, for a start that succeeds and for one that fails); a stop of a Blocked component and of one that is not built
  yet, twice; both requests while the instance does not run.
- The random runs (`components/test-graph/tests/random_runs/run.rs`, `must_refuse`): a start of a component that runs,
  and a stop of one that is at rest and is not to run, must succeed. After such a request at a rest no component has
  had a call: check that too.

You may change: the files named above, `lib/src/graph/engine/controller/`, tests under `lib/tests/`, the three files
`run.rs`, `checks.rs` and `findings.rs` of the random runs, and `deleted-tests.tsv`. Nothing else, and never a model
or a rules page. No new public name.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`--stress-count 20`) | all pass |
| `random-wide` | `stress.py` (in `lib/spec/overhaul/`) with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | no failure that the step before did not have |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

The replay of the unit model (`lib/tests/management/unit_replay.rs`) leaves such requests out until the next step.
Leave its files as they are.

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a
warning of `timed.py`. Stop after 75 minutes of wall time and report where you are.

## The report

```text
STEP 107-code: done | not done | blocked
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```
