# Plan 8.2: one rule for the index of an object

STEP 8.2-index: the index of a component belongs to the object that the component has now. An exchange takes it from the
old object and gives it to the new one, and a put-back takes it back. A store in memory behaves as one on disk.

It comes after 8.2-query (`plan-8-2-query-in-open-change.md`), from its review, and after 8.2-engine-3b, in the same
working copy. Nothing waits for it. It takes code away and ends three open points.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Other
steps run in other copies and the texts are merged later: in `controller/switch.rs`, `launch.rs` and `event_loop.rs`
change only the lines that you need, and move and rename nothing.

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.
One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, all of it; the rules C6, C7, G6 and P10 in `lib/spec/rules/computation-graph.md`; UF2 and UF3
  there; the rules 21, 40, 50 and 54 in `lib/spec/rules/drasilib-as-a-unit.md`.
- `graph-runner/src/index.rs` (`LaterIndex`, `OfAnObject`), `Runner::gives_index`, `controller/later_side.rs`, `OldPlace`
  and `closes_the_store` in `controller/data_flow.rs`, `has_replaced` and `place_before` in `controller/staged.rs`, and
  `lib/src/graph/component_stores.rs`.

The example: `orders` -> `big-orders` -> `email`. `big-orders` counts its orders in an index.

## What is wrong

1. **An object that never got its place comes back with the wrong index** (the review of 8.2-query; read, and shown in a
   small model of the reviewer: 3,123 of 60,000 random sequences in which a store sometimes does not open, none when
   every store opens). `big-orders` has its index on disk. (a) A best-effort change gives it other columns, and its store
   does not open at the exchange, so it is Failed. A start would still repair it. (b) An all-or-nothing change follows and
   is put back. (c) The object from (a) comes back with another store, but its handle belongs to the store that it was
   built for. Every start then fails: "the indexes of a component without an object are closed". Only `replace`, another
   change or a new process helps.
2. **The old object can still reach the index** after an exchange in the same place. The contract allows a call only in a
   step or in `start`, and the query keeps to that, but nothing stops another author.
3. **Best effort loses an index in memory** when a resource of the component, such as its identity provider, is replaced
   under its name (ran: index 1, 2 beside state 3, 4). An all-or-nothing change refuses such a request.

## The rule

- *One owner.* Every object gets an index that it can use only while it is the object of its component. The exchange takes
  it from the old object and gives it to the new one, in the one step in which the runner takes the new object. A put-back
  does the same the other way round, with the index of the place that the component has then. After the object has gone
  each call is refused.
- So no object has to remember the place that it was built for: `OldPlace`, `has_replaced` and `place_before` go.
- *The price.* A call of an index is on the path of every record of a query. Today it costs one atomic load. Keep it
  there: no lock in a call. Measure it with the benchmark of the runner that uses an index (`graph-runner/benches/speed/`,
  its head says how; in instructions, as Part A of `stage-8-step-6-catalogue.md` says): not more than 1 in 100.
- *A store in memory is like one on disk.* `close` with the data kept puts its set of indexes aside, `open` puts it back,
  and `close` with the data given up drops it. Then `in_memory`, `without_a_store`, `is_in_memory` and the two forms of
  `closes_the_store` go, and point 3 is repaired by it.

## Tasks

1. Tests first: one for each of the three points, and each fails before your change. For point 1 use the store of the kit
   that can refuse to open (`lib/tests/support/`; if there is none that can do it for one call, make the smallest one).
   Beside them, because nothing shows them today: a store that does not open in an all-or-nothing change; a change that
   takes `big-orders` from memory to disk and one the other way, each applied and put back.
2. The rule, and what it makes unnecessary goes.
3. The sentences that it makes untrue: the heads of `later_side.rs` and `index.rs`, `lib/AGENTS.md`.

You may change: `graph-runner/src/{index, runner, lib}.rs` and `graph-runner/src/world/{commit, exchange}.rs`,
`lib/src/graph/component_stores.rs`, `controller/{data_flow, later_side, staged}.rs`, the lines of `switch.rs` and
`launch.rs` that call them, tests in `graph-runner/tests/`, `controller/tests/` and `lib/tests/management/`, and the line of
`lib/AGENTS.md`. Never a model or a rules page, and no new name that a host or an author can see.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-three` | `cargo clippy --locked -p drasi-graph-runner -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` | all pass |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
| `new-tests` | each new or changed test 300 times with 16 at once (`repeat.py`) | 0 failed |
| `random-stress` | `stress.py` with the seeds 1079 and 1256 of `g7_c2_random_runs_with_real_queries`, 20 runs each | 0 failed |
| `speed` | before and after | not more than 1 in 100 |

Stop and report when you meet a choice that the rules do not settle or a test that you would have to weaken. Stop after
90 minutes of wall time and report where you are. The report: what changed and how many lines went, the summary lines,
what each new test said before, the numbers of the speed, what no test sees, and what you found and did not repair.
