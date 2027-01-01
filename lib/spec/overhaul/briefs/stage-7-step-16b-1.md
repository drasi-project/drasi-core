# Stage 7, step 16b, part 1: a call that has no room is made later, and a removal leaves the store

STEP 7-16b-1: what the engine cannot tell the runner because the store is too far behind, it tells as soon as the store
has gone on; nobody fails because of that wait; and a removed component leaves `disk`.

It is the first of six parts. The map of the six is in `drafts/stage-7-step-16b-1.md`. A host is refused `kind: logged`
until the end of 16c, so these are tests of the engine. A fault that you meet beside your tasks is one line in your
report.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run every
cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo
command at a time.

**Who works beside you.** 8.2-name, part 2a, changes `Places::has_again` and lines of `reconcile/realize.rs`; 8.2-erase
changes `desired_flow`. The tasks 1, 2, 3 and 5 can start before those texts are there: change no line of `has_again` and
of `desired_flow`, and in `realize.rs` only the lines named below. **Task 4 waits for 8.2-name, part 2a.**

## Read first

- `lib/spec/AGENTS.md`; the rules L1, L2, LG1, LG3, LG5, G5, P5, P7, P10, P12, P14 and T2 in
  `lib/spec/rules/computation-graph.md`.
- `follow`, `behind`, `inStep`, `released` and `atRest` in `lib/spec/graph_flow_logged.qnt`.
- The head of `graph-runner/src/world/on_the_line.rs`: a call that is refused for want of room has done nothing.
- In `lib/src/graph/engine/controller/`: `Places::follow` in `data_flow.rs`, `next_of_the_log`, `log_goes_on` and
  `waits_for_room` in `data_flow/logged.rs`, `follows_the_exchange` in `switch.rs`.

## What is wrong

The example: a logged graph `orders` -> `big-orders` -> `email` with the store `disk` and `stepsBehind: 0`. A change
removes `email`. Its `dispose` puts the erase on the line of writes, and the line is full until `disk` has answered. A
moment later the change is committed, and `Places::follow` tells the runner what left. Each call answers
`WaitsForTheStore`. So with `stepsBehind: 0` this is what happens at most changes. All of it is read, not run; the lines
are those of `data_flow.rs` in the group of 8.2-engine-3b and 8.2-quick-updates.

| Call of `follow` | Today, when there is no room |
|---|---|
| `add` (1035) | right: the component is in `without_room`, and the loop follows again when there is room |
| `connect` (1189) | asked again, but its reader gets a failure first (`connects_or_says_why`, 1148) |
| `leaves` (934) | one line in the log. `has_left` is set, so nobody asks again |
| `disconnect` (967), `remove` (`Running::forgets`, 386) | asked again only at the next change of a host. When the graph wants the component again with other sizes, the wait becomes `Member::problem`, and its build fails with it |
| `sender_is_back` (`is_back`, 1280) | an error in the log. Then `connect` is tried, and when room came between, that is refused: the port has its sender still |
| `command` (`has_again`, 1381) | lost. 8.2-name, part 2a, takes this call away |

`renamed`, `names_provider` and `gives_index` never wait. The hooks (`Link::ask`, `Wired::rests`, `Wired::disposed`) wait
already, each in its own operation. The controller itself never waits for the store, and that stays so.

## The tasks, in this order

**1. Each call is made when there is room, and the graph is Changing until then** (LG1, L2, P12).
   - Every call of `follow` that can answer `WaitsForTheStore` goes through one function, which puts its component into
     `without_room`, so that no later call forgets it. Only this answer counts: the usual answer of `remove` is
     `HasAReader`, and with that one in the set the controller would follow without a pause.
   - `without_room` is emptied at the beginning of `follow`. Today that is after the first calls (919).
   - `has_left` is set at once, as today. A mark of its own says that the runner has not heard `leaves` yet.
   - `DataFlow::behind` (1789) names the components of `without_room` too, also one that the configuration has no more,
     and when the last one is out, the state is published again. Decided: the graph is Changing while a removal waits for
     `disk`, so `settled()` waits for it. With a store that hangs, it is Changing until the store answers.

**2. No wait is taken for a refusal** (L2, T2, P7).
   - `DataFlow::connected` (1743) tells three things apart: the connection is made; it comes (when there is room, or after
     a switch); it is refused. `Unconnected` says which, in place of a text only.
   - Five callers make a failure of each `Err` today: `deploy.rs` (107 and `record_what_does_not_fit`, 237), `switch.rs`
     (786), `reconcile/realize.rs` (515) and `reconcile/kept.rs` (59). Repair it once, in `bind` and `check_connection`:
     only a refusal is an error, and only a connection that is made is published as Bound. `commit.rs` (350) and
     `clear_resolved_connections` (`realize.rs`, 401) ask whether it is made.
   - When a connection that waited for room is made, the controller publishes it and starts its reader by itself, with the
     function that does it after a switch (the second half of `follows_the_exchange`).
   - `orders` is back while there is no room, and `big-orders` has run: `big-orders` keeps its object and its place, and
     `connect` is not tried meanwhile.
   - A component that goes and comes with other sizes waits like a new one, with no failure.

**3. A removal leaves nothing** (LG3, P10, G5).
   - After the removal of `email` and the next write of the graph, `disk` has nothing of `email` but its epoch (C9), and
     the runner does not know it. With 3b the buffer of a sender stays as long as a reader waits for that sender.
   - A removed place holder that `email` reads leaves with its last reader, in the same process. By reading the runner
     does this already (`World::remove`). The test comes first; repair only what it shows.
   - Three tests make a second change of the host only because nobody asked again ("A later change asks again when the
     store had no room for it"). Those changes go: `tests/absent_senders.rs` (117 and 142), `tests/logged.rs` (1484).

**4. A component that is back under its ID begins again** (LG3). After 8.2-name, part 2a. `email` is Pending, because its
secret store is away. It is removed while there is no room, and `apply_snapshot` brings it back with the same ID. Today
`has_again` takes `has_left` back, so the erase is never made, and the new object goes on with the data of the removed
one. Afterwards `email` waits with no failure until the erase is on the line, and begins with a new epoch. The same over
a crash is part 3b.

**5. A shutdown ends a call that waits for the store** (P14). By reading it does. One test; repair only what it shows. That
a `stop` cuts the work that waits for the store, at its limit, is shown already
(`u4_a_stop_that_cuts_the_end_of_the_work_loses_no_refusal`).

If the time does not allow all, 5 is left, and then the place holder of 3.

## What is not in this step

- The switch of a component: 8.2-name, part 2a, makes a book of the switches by ID, and part 2 of 16b writes it to the
  configuration store.
- Other ports and inputs. The runner refuses them in a logged graph today (`NotInALoggedGraph`), so `moves`, `prepares` and
  `built_with` are part 5.
- A loss of data and an erase over a crash, and all-or-nothing changes: parts 3 and 3b. What a start keeps, the pruning
  and the rename of a place holder: part 4.
- The words of the cause while a component waits for room (`waits_for_room`): 16c.
- An order among those who wait at a full line. It needs a change of the runner.
- `graph-runner/`, `graph-flow/`, the models and the rules pages. No new setting, no new public name.

## The tests

In a new file `lib/src/graph/engine/controller/tests/logged/room.rs`, with the helpers of `tests/logged.rs` (`Shop`,
`scripted_disk`, `line`, `of_the_flow`, `rows`). All on the paused clock, with `stepsBehind: 0`. Each fails before its
repair, or the report says why it passes.

| Test | What it shows |
|---|---|
| `lg1_p12_a_change_goes_on_when_the_store_does` | One change removes `email` and adds `audit` while the line is full. Until the store answers: Changing, and no failure in any publication. Then, with no other change, `audit` runs and the runner does not know `email`. After it the controller rests |
| `lg1_a_connection_that_waits_for_room_fails_nobody` | `email` is Blocked because `big-orders` is not there. `big-orders` comes while the line is full, and `email` runs with no failure in any publication |
| `lg1_p5_a_sender_is_back_while_the_store_is_behind` | `orders` leaves and comes back, and `big-orders` keeps its object and gets the next order |
| `lg1_a_component_with_other_sizes_waits_for_room` | it is built once, with no failure |
| `lg3_a_removal_leaves_nothing_on_disk` | the rows of `email` after the next write |
| `lg3_a_removed_place_holder_leaves_with_its_reader` | its rows go in the same process |
| `lg3_a_component_that_is_back_under_its_id_begins_again` | task 4, with `with_external_ids` |
| `p14_a_shutdown_ends_a_call_that_waits_for_the_store` | task 5 |

**How to fill the line.** A gate that is closed before the change only holds the `stop` of `email` back. So hold the hook
`Dispose` of `email`; when it has been entered, take `disk.hold_stored()` and let the hook go. Its erase takes the one
place, its answer is held, and the follow of the commit finds no room. For a component that is only added: take
`hold_stored()`, push one order, wait for `gate.entered()`, and then make the change.

## Done means

fmt; clippy of `drasi-lib` and `drasi-test-graph` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`;
the whole judged run `python3 lib/spec/conformance.py` once, 0 known differences, 0 not allowed; each new or changed test
50 times with 16 at once (`repeat.py`). The long random runs are the primary's. `lib/AGENTS.md` says what is so.

120 minutes. Stop then and report where you are. The report: what each call of `follow` does now when there is no room;
what changed; each new test with what it said before; your decisions; and one line for each thing that you found and left.
