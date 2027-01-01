# Plan 8.2: an all-or-nothing change can change a query, and add one

STEP 8.2-query: an all-or-nothing change that gives a continuous query another text, or adds a query, is applied. Today it
is always put back.

Found by the engineer of 8.2-open on 2027-01-01, with a real query, each time: "the change that brings this component is
not applied yet". For a query that is added it is by reading. Every test of an all-or-nothing change until now had
scripted components, which take no index.

You work in `<checkout>`, which the primary names, a working copy with no branch of its own. You are the only writer in it.
Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Begin every shell
command with

```sh
source <files>/<the file that the primary names>
cd <checkout>
export CARGO_BUILD_JOBS=8 NEXTEST_TEST_THREADS=8
```

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`,
one cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- C7, C10, B6, B7 and G6 in `lib/spec/rules/computation-graph.md`; the rules 20, 33, 40, 50, 54 to 58, 60 and 61 and UF1 to
  UF5 in `lib/spec/rules/drasilib-as-a-unit.md` and the page beside it; the heads of `lib/spec/unit_change.qnt` (H2 to H4)
  and `lib/spec/unit_flow.qnt`.
- `Build::index` and `IndexHandle` in `components/contracts/src/contract/build.rs`, and how the query component uses what it
  gets.
- `lib/src/graph/engine/controller/later_side.rs`, all of it; `staged.rs` from `WithoutPlace` and `ToStage` on;
  `new_place`, `link` and `later_side` in `data_flow.rs` beside it; `index` in `graph-runner/src/side.rs` (`staged.index()`)
  and what makes a staged place in `graph-runner/src/world/`.

The example: `orders` -> `big-orders` -> `email`, where `big-orders` is a real query.

## The fault

A query takes its index store in `build` (C7). In a best-effort change the new object is built with a place in the flow that
waits beside the old one, and that place answers `index()` and nothing else before the exchange. In an all-or-nothing
change the graph has the settings of the change only from the apply (unit rule 58), so the object is built with
`LaterSide`, which has no place behind it: `index()` ends in `has_no_place()`, the build fails for good, and the change is
put back (unit rule 20).

## Tasks

1. **Tests first**, in a new file `lib/tests/management/a_query_in_a_whole_change.rs`, with the real query
   (`lib/tests/support/query.rs`, `real_query.rs` shows how) and a paused clock where the query allows it:
   - another text: `big-orders` takes orders above 100 and then above 1,000. The change is applied. The query begins again
     with the new text, and so do its readers (B7): `email` has what the new text gives for all orders, each once;
   - a query is added, beside a reaction that reads it;
   - a setting that keeps the data of the query (look at what its type answers, `loss_of`): the new object goes on with the
     data of the old one, and each order is counted once (UF2);
   - each of the three put back: by a failure of `email` after the apply, by a withdrawal before the apply, and by the time
     limit. The query from before goes on and has lost nothing and counted nothing twice;
   - a text that cannot be compiled: the change is put back with that cause, and the running query has noticed nothing;
   - the same with a scripted component that takes an index, if the kit has one or a small one in the test can do it: the
     repair is for every component with an index, and not for the query alone.
2. **The repair.** An object that is built before the apply gets an index in `build`. What must hold:
   - It is the index that the component works with after the switch. A component that begins again has an empty one, and one
     that keeps its data has the data.
   - Before its switch the new object changes nothing in the index that the running object works with, and reads nothing of
     it (unit rule 50: the running graph notices nothing of a change that is prepared). Say what holds that: who can call
     the index before the switch, and what the call says then.
   - An object that is thrown away leaves nothing behind, also in a store on disk.
   - Two ways are near. (a) The runner makes the index early, as it does for a place that waits beside another one, and the
     place takes it over when it comes. (b) The handle looks for its store at each call. With (b) each call of a step pays
     for the look, so (a) is better if nothing stands against it. Choose, and say why. When neither fits without a change of
     the contract (`components/contracts`), stop and ask.
   - Look also at what else an author can ask of the graph in `build` and `initialize`, and what `LaterSide` refuses there:
     is there one more thing that a real component needs?
3. **What a host reads** while the query is prepared, and when its text is wrong: `open_change()`, `needs_fixing()`. No new
   names.

You may change: `lib/src/graph/engine/controller/{later_side,staged,data_flow,switch}.rs` and the tests beside them, one
line of another file of the controller that your work forces (name it), `graph-runner/`, tests under
`lib/tests/management/` and `lib/tests/support/`, and a line of `lib/AGENTS.md` that your change makes untrue. Nothing else:
another engineer works in the rest of the controller and in the management, so keep your changes there small and in one
place. Never a model or a rules page. No new public name of `drasi-lib`.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-three` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `conformance` | `python3 lib/spec/conformance.py`, which runs all tests of `drasi-lib` and of the test graph | passed, 0 known differences, 0 not allowed |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`, if you changed the runner | all pass |
| `new-tests` | each new test 20 times, and 400 runs of `repeat.py` with 24 at once | 0 failed |
| `random-stress` | `stress.py` with the seeds 1079 and 1256 of `g7_c2_random_runs_with_real_queries`, 20 runs each | 0 failed |

`repeat.py` and `stress.py` are in `lib/spec/overhaul/`. One selection of packages for the test runs of `drasi-lib`:
`-p drasi-lib -p drasi-test-graph`, narrowed with `-E`.

Stop and report when you meet a choice that the rules do not settle, or a test that you would have to weaken. Stop after 90
minutes of wall time and report where you are. The report: what changed, the summary lines, what each new test said before
the change, which way you took and why, who can touch the index before the switch, the pieces that no test sees, and what
you found and did not repair.
