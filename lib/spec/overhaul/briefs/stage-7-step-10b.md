# Brief: stage 7, step 10b: several writes in one answer of the store

STEP 7-10b: the graph goes on writing while `disk` syncs, and one sync is for everything that is applied by then. Today
each write of a logged graph costs one sync of the disk, also with `stepsBehind: 100`.

It waits for part 4 of 16b. It is speed only: no model, no rule and no word of a host changes. Beside it work 16c part 2
(one line in `World::store_failed`) and 8.6-trace (`world.rs`, the moments): bring the texts together by hand.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command and every loop
of runs goes through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo command at a time.
Written on 2027-01-01 by reading: nothing was run. A fault beside your tasks is one line in your report.

**Read first:** the rules L1 to L4, L6 and A15; `plan.md`, stage 7, step 10, "Open after it"; the head of
`graph-runner/src/line.rs`; `GraphLog` in `core-types/src/interface/graph_log.rs`, "The writes"; "When the store has a
write" in `components/state-stores/rocksdb/src/graph_log.rs`.

## What is there (read)

| Who | Today |
|---|---|
| The contract, RocksDB, the scripted store | They can do it already. `write` applies a write. `stored(n)` syncs everything that is applied when it begins, and writes go on meanwhile. The shared suite has a case for it (`the_store_tells_how_far_it_is`). **Nothing changes in a store.** |
| The flow core | `Logged::next_write` gives nothing while one write is out (`out: bool`). |
| The runner | `line.rs` does one after the other: take a write, apply it, sync, answer, take the next. |

So with `stepsBehind: 100` a hundred steps wait on the line, and each pays its own sync. `big-orders` pays twice: its
next session waits until its last write is applied, and that waits for the sync of the write before.

## What the step settles

| Question | Answer |
|---|---|
| How many writes may be applied and not stored? | As many as the line has: a write stays on the line until it is stored, so never more than `stepsBehind` (L2). No second number, and no new setting. |
| Who decides when to sync? | The task of the line. A sync begins when the last one has ended and something is applied that the store does not have. It is for all that is applied by then. Nobody waits to fill a group. |
| What reads meanwhile? | From the store only the sessions of the indexes. They see every applied write, as today. The buffers are in memory: a continuous model takes a record that is only on the line (L2). |
| What waits for "stored", and not for "applied"? | What waits today: the answer to a push (L3), a record for a reaction (L3), a reaction that begins (A15), a push that would drop a record (L6), and room on the line (L2). An erase is a write like every other: nobody waits for it. |
| A write fails behind others that are applied? | The graph ends at once, as today, and each push that has no answer yet gets the error. The log takes nothing after it, so what it has is a beginning of the line. The next opening says how long that is, and the outside sends again what it got no answer for (A16). |
| A crash there? | The same: the store has the first n writes, with n between the last one that it called stored and the last one that was applied. |
| One component has at most one step that is not applied | Stays: two open sessions of one component would be another contract of the store. Its price goes, because a step waits for the write before it and no longer for a sync. |
| `stepsBehind: 0` and `1` | Nothing changes: one write is on the line, and it has its own sync. Each step is stored as it happens. The gain begins at 2. |

A source that awaits each push still pays one sync for each: "accepted" means stored (L3). Pushes side by side share
one, also those of several sources, and so do all steps after them.

## The tasks, in this order

1. **The bench, and its numbers before the change** (`lib/benches/logged_graph.rs`, with its entry in `lib/Cargo.toml`).
   `orders` (`drasi.source/application`) -> `big-orders` (the real query, `total > 100`) -> `email` (`on_change`, which
   counts), through `DrasiLib`, with the log in RocksDB in a folder of this disk and `KeptStore` for the configuration.
   A store around the one of RocksDB counts the calls of `write`, and the calls of `stored` that had to sync, with their
   time.
   - Cases: `stepsBehind` 0, 10, 100 and 1000, each with one push at a time and with 100 pushes side by side
     (`input.send`), five seconds each. No more than 500 orders are on their way to `email` at one time, so no reader
     loses its place.
   - One line for each: "100 behind, 100 side by side: … orders a second, … writes, … syncs, … writes for each sync, …
     ms for a sync".
   - It is a release build of `drasi-lib` with RocksDB, which is long: start it first, and write task 2 meanwhile.
2. **The flow core** (`graph-flow/src/log.rs`, `flow.rs`, about 25 lines). `out` is the number of writes at the front of
   the line that the caller has taken. `next_write` gives the oldest one that is not out. `store(number)` stays the
   action of the model: one write, the oldest, in order. So the caller answers each write of a group by its own call.
   `store_failed` takes any number that is out. `write_is_out` stays, and a new question says whether there is a write
   to give. A crash forgets all that is out.
3. **The world of the runner** (`world/on_the_line.rs`, `world/flow.rs`, about 40 lines). `World::stored` takes all
   writes of one answer, under one lock. For each, in order: `store`, `Observed::Stored`, the time that it took,
   `accepts`. Then once: `begins_first`, `goes_on`, and the components that waited. The pushes are answered last, as
   `Made::answers` says. `wakes_the_line` asks for a write to give. `stores_all` answers everything that is out.
4. **The task of the line** (`line.rs`, about 90 lines). One task, with two futures that live over the loop: one applies
   the next write, and one is `log.stored(the last applied)`. Take care of three things:
   - `select!` must not drop either of them while it works: a `write` that is dropped is applied or not, and nobody
     knows.
   - A log that has a write as soon as it is applied (`stored_through` has its number) is answered at once, as today. So
     most tests see no difference.
   - The number that `stored` returns can be higher than the one that was asked for. It counts.
5. **Texts:** the heads of `line.rs` and `Flow::next_write`, `graph-flow/src/lib.rs` ("One write is out at a time"), and
   `Script::hold_stored` in `components/scripted/`: writes go on while it holds an answer.
6. **The numbers after the change**, on the same machine, with its load at both runs.

A test that holds an answer (`hold_stored`) and counts writes can see more of them now. Change only the number there,
and never what the test says of who waits.

## The tests

| Test | Where | What it shows |
|---|---|---|
| `l1_each_write_is_given_out_once_and_in_order` | `graph-flow/tests/flow/writes.rs`, for `l1_no_second_write_is_given_out_before_the_first_is_answered` | Three are out. An answer for the second before the first is refused. |
| `l4_a_crash_goes_on_from_any_write_that_was_out` | the same file, and the store of the random scripts (`store.rs`) takes more than one | 0, 1, 2 or 3 of three writes are in the store |
| `l1_l3_one_answer_is_for_every_write_that_was_applied` | `graph-runner/tests/runner/together.rs`, new, as all below | `hold_stored`, five pushes side by side: five writes are applied, and no push has an answer. Then all have one, in their order. |
| `l2_applied_writes_are_steps_that_the_store_does_not_have` | | `stepsBehind: 3`: the fourth step waits, although three are applied |
| `l3_l6_a15_who_waits_for_the_store_waits_for_the_sync` | | The write is applied: `email` has no record, a full buffer drops none, and a new reaction does not begin |
| `c6_a_component_goes_on_while_the_store_syncs` | | `big-orders`, with an index, does three steps while one answer is held |
| `l1_l4_a_write_that_fails_behind_others_leaves_a_beginning_of_the_line` | | Three applied, the fourth fails, or the process ends at it or after it. The next runner goes on from what the log has, without a hole and without an order twice. |
| `l1_a_runner_that_closes_waits_for_the_last_sync` | | `close` returns when the log has every step |
| `a_write_goes_on_while_a_sync_runs` | `components/state-stores/rocksdb/src/graph_log/tests.rs` | The lock of the sync is held: the next write is applied, and one answer covers both |

`l2_at_zero_no_second_step_happens_before_the_first_is_stored` and
`l1_the_next_session_of_a_component_waits_for_the_write_of_the_one_before` stay as they are and pass.

## What is not in this step

Another store than RocksDB and the scripted one; `syncWrites` of RocksDB, with which each write syncs by itself as the
host asked; several steps of one component at once; a wait or a size for a group; another default of `stepsBehind`
(question 31 of the page, the owner's); the speed of one write.

## Done means

fmt; clippy of `drasi-graph-flow`, `drasi-graph-runner`, `drasi-scripted-components`, `drasi-state-store-rocksdb`,
`drasi-test-graph` and `drasi-lib` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`; all tests of
the first five, and of `drasi-lib` those with `logged` in their name; `python3 lib/spec/conformance.py` once, 0 known
differences, 0 not allowed; each new or changed test 50 times with 16 at once (`repeat.py`). No long runs. No code of a
memory graph changes, so its bench is not run.

The bench says at least 10 writes for each sync at `stepsBehind: 100` with 100 pushes side by side, and the same as
before at 0. If not, say what holds it back, and do not look for more.

150 minutes. Stop then and report where you are. The report: the two tables of the bench, the lines of each crate, each
test that you changed and why, your decisions, and one line for each thing that you found and left.
