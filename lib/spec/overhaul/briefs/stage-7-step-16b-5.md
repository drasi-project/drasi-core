# Stage 7, step 16b, part 5: in a logged graph too, a change gives a component other ports and other inputs (the engine)

STEP 7-16b-5: a change that gives a component another place works in a logged graph as it does in a memory graph: for a
component that works, for one at rest, for one without an object, and for one that has run only in an earlier process.

*Another place* means: other ports, other inputs, another window, another size of a buffer or another way to start. Part
4 is the runner, and two people can do both at the same time. The two replace the drafts of both parts. This one comes
after part 3. A host is refused `kind: logged` until the end of 16c, so these are tests of the engine. A fault that you
meet beside your tasks is one line in your report.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run
every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`,
one cargo command at a time. Written on 2027-01-01 by reading: nothing here was run.

## Read first

- `lib/spec/AGENTS.md`; the rules K2, P4, P5, P7, B7, G6, LG2 and LG3 in `lib/spec/rules/computation-graph.md`; the unit
  rules 12, 43, 50, 54, 56 and 61 in `drasilib-as-a-unit.md` there.
- In `choices.md`: "A logged graph with data", pick 3, and "The log of a logged graph says whose data it has".
- In `lib/src/graph/engine/controller/`: in `data_flow.rs` `Places::follow`, `moves`, `returns`, `asks_for`,
  `WithoutRoom`, `DataFlow::new_place`, `checks_place`, `has_run`, `FlowView::has_data` and `Wired::built_with`;
  `take_place` in `launch.rs`; `comes_back`, `follows` and `other_set` in `reconcile/preview.rs`.
- `u6_other_ports_are_built_beside` and the tests beside it in `lib/tests/management/active_and_staged.rs`: what a
  memory graph does.

## What is wrong

`orders` -> `big-orders` -> `email`, logged in the store `disk`. `big-orders` has counted 100 orders. Today (read):

| The case | What happens |
|---|---|
| `big-orders` works. A change gives it one more column, another input, window, size or way to start | the runner refuses the place: a build that failed, for good. All-or-nothing: it is always put back. Part 4 repairs the runner |
| `big-orders` has had no object since the start, because `vault` is away. A change gives it another port or input | `Places::follow` takes its inputs away one by one, removes it and adds it again. The runner refuses each of these calls while the log has its data. With another port `big-orders` is CreationFailed until the process ends, and another input is refused |
| `email` has data of an earlier process and has not started since. A change gives it another input | `DataFlow::has_run` is a mark of this process. So the preview leaves `email` its object, and the runner refuses the input |
| A preview of a change that takes `orders` away | `FlowView::has_data` says yes for each component of a logged graph, also for one that never ran |

## From part 4

`Runner::prepares` takes a component of a logged graph, also one without an object. `built_with(&prepared, object,
record)` exchanges. `gets_its_place(&prepared)` gives a component without an object its other plan and inputs, and
erases its data. `has_something_of(id)` says whether a component has something to lose. Agree on the names and the
signatures in the first ten minutes. Until part 4 is in your copy, you write against them, and the tests of tasks 2 to 5
are red.

## The tasks, in this order

**1. The runner says who has something to lose** (K2, P5, unit 61). In a logged graph `has_something_of` answers it in
four places: `DataFlow::has_run`, `DataFlow::only_renames_provider`, `has_run` in `Places::returns`, and
`FlowView::has_data`. In a memory graph the mark of the mailbox stays. So a component that waits for its first sender
keeps its object when that comes. The line of `later.md` on a preview in a logged graph goes with this task.

**2. The exchange** (G6, rules 43 and 50). With part 4 the preview, the build beside, the stop and the exchange are
those of a memory graph. This is left:
   - `Wired::built_with` gives the record of part 3 (`Link::has_its_data`, from the `configured` of `take_place`), and
     waits for room as `Wired::built` does: the object goes back into its slot, and the call is made again.
   - **No wait is taken for a refusal** (L2). `prepares` answers `WaitsForTheStore` while the rest of another call
     waits: when `big-orders` has just got the port that `email` is to read, for example. `DataFlow::new_place` and
     `checks_place` make a build that failed of every error. For this one the build stays due (`Build::Due`, as
     `prepare` in `open_change.rs` has it for `OperationInProgress`), and the controller looks again when there is room:
     through `WithoutRoom::calls`, as in part 1.

**3. A component without an object stays in the flow, and gets its other place in one call** (LG3). In a logged graph
only what has left the definition is in `goes`, and what the runner did not take.
   - Which ones, of those that the runner has: each that is not in `waiting` and gets other ports or another flow, and
     each that gets other inputs and has something to lose. One with an object that has something to lose is in
     `waiting`, because the preview gives it a new object.
   - In the first half of `follow` nobody touches it or its inputs. After the loop that adds, when each new sender is
     there: `prepares` and `gets_its_place`, through `WithoutRoom::calls` for it and its senders, because a new sender
     can wait for room too. Then its `Member` and `inputs` have what is new, as in `Places::moves`. A sender that has
     left and that nobody reads any more is forgotten, as there.
   - An input that cannot be made yet is left out of the call and goes the way of every connection: its sender has no
     plan, or gets the port with its own next object (`is_of_a_new_port`).
   - A reader whose sender is only back keeps its way (`returns`, `sender_is_back`).
   - One that is refused is asked once more after the others, because two components can change their order (K6). Then
     the refusal is its `Member::problem`. So is the reason when its ports cannot be read now, and it stays as it is.
   - Its data goes at the commit, and not with its next object: so it is in a memory graph, where such a component
     leaves the flow and comes back. Its next object finds no record, and begins (part 3).

**4. The readers keep their objects** (B7). In a memory graph the readers of such a component get another object,
because it leaves the flow (`comes_back` and `follows` in the preview). In a logged graph it stays, so `comes_back` is
empty there.

**5. An all-or-nothing change** needs no line of its own: `checks_place`, the apply and the put-back use the same
exchange. Show it with the last two tests below.

**6. The words**: the heads of `controller/switch.rs`, `controller/data_flow/logged.rs`, `follow_graph` and
`Places::follow`; `lib/AGENTS.md`.

If the time does not allow all, 3 and 4 are left whole, with their tests, and you say so.

## What is not in this step

- A place holder that gets its plan in the same process or is back under its ID; a reader beside a provider without a
  plan; a newer plugin with other ports. They are lines of `later.md`.
- `graph-flow/` and `graph-runner/`: part 4. No model, no rule, no new setting, and no new public name of `drasi-lib`.

## The tests

In a new file `controller/tests/logged/places.rs`, with the helpers of `tests/logged.rs` and `tests/logged/room.rs`. The
scripted model of `Shop::that_counts` has its ports from its settings `inputs` and `outputs`. Each test fails before its
repair, or the report says why it passes.

| Test | What it shows |
|---|---|
| `lg3_another_place_is_built_beside` | one more port, another input, another window, size and way to start. The old object works until the new one is there; `orders` and `email` keep their objects; the count begins at 1, and `email` gets each later order once; `disk` has nothing of the old epoch |
| `lg3_another_column_is_another_place` | a kind of the test module whose setting names its columns (`Schema::row`), as a query has them |
| `u50_a_new_object_that_cannot_be_built_leaves_the_old_one_working` | with another input: the old count goes on, and the cause names the build |
| `lg3_another_place_holds_over_a_crash_at_each_write` | `crash_at_write` and `crash_after_write` at each write of the change, 0 and 2 steps behind. The next process has the new ports and inputs, counts from 1 and has no cause, and the one after it goes on |
| `lg3_a_component_without_an_object_gets_another_place` | the second row of the table, with a port and with an input. When `vault` is there, it counts from 1. `email` keeps its object |
| `k2_data_of_an_earlier_process_counts` | the third row |
| `k2_a_component_that_never_ran_keeps_its_object` | `big-orders` waits for `returns`, and is built once |
| `lg1_another_place_waits_for_room` | `changes_at_a_full_line`, with an object and without one, and a port that `email` is to read: Changing, and no failure in any publication |
| `p7_a_reader_of_a_port_that_goes_waits_for_it` | `email` is Blocked, and begins again when the port is back |
| `u12_a_preview_says_what_another_place_loses` | `big-orders` and `email`, and the change loses exactly that. For components that never ran: nothing |
| `u54_another_place_in_a_whole_change_goes_back` | the switch is made, `email` fails, and the change goes back to the same object, which begins again |
| `u56_another_place_in_a_whole_change_holds_over_a_crash` | a crash at each write of the change. The next process has the settings from before, and after the end of the change the new ones |

## Done means

fmt; clippy of `drasi-lib`, `drasi-test-graph` and `drasi-graph-runner` with `--all-targets -- -D warnings`; `python3
ci/check_code_names.py`; the whole judged run `python3 lib/spec/conformance.py` once, 0 known differences, 0 not
allowed; each new or changed test 50 times with 16 at once (`repeat.py`). The long random runs are the primary's.

150 minutes. Stop then and report where you are. The report: for each row of the table what happens now; what changed;
each new test with what it said before; your decisions; and one line for each thing that you found and left.
