# Stage 7, step 16b, part 4: in a logged graph too, a component gets another place in one step (flow core and runner)

STEP 7-16b-4: the runner exchanges an object together with its plan and its inputs in a logged graph as it does in a
memory graph. The component is erased through the line of writes, gets its other definition while nothing is kept of it,
and begins again. That is one call.

*Another place* of a component means: other ports, other inputs, another window, another size of a buffer or another way
to start (`NewPlace` in the code). Part 5 is the engine, and two people can do both at the same time. The two replace
the drafts of both parts. This one comes after part 3 (the record) and after step 109-flow, which changes the same
files; task 1 needs only 109-flow. A fault that you meet beside your tasks is one line in your report.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run
every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`,
one cargo command at a time. Written on 2027-01-01 by reading: nothing here was run.

## Read first

- `lib/spec/AGENTS.md`; the rules B7, G3, G6, G10, P7, L1, L2, LG2, LG3 and LG5 in
  `lib/spec/rules/computation-graph.md`; the unit rules 40, 43 and 50 in `drasilib-as-a-unit.md` there.
- `follow`, `released` and `begunAgain` in `lib/spec/graph_flow_logged.qnt`: a component that is not in the graph is
  erased, and begins again when it is back.
- `graph-flow/src/graph_flow/in_place.rs`, and in `graph-flow/src/log.rs` `Logged::moved`, `Marks::moved`,
  `with_other_ports` and `begin_again`.
- In `graph-runner/src/world/`: `exchange.rs`; `gives_up`, `begins_again` and `releases` in `sender_back.rs`; the head
  of `on_the_line.rs` and `Rest` there; `begins_with_its_plan` in `without_a_plan.rs`.

## What is wrong

`orders` -> `big-orders` -> `email`, logged in `disk`. A host changes the text of the query `big-orders`, and its rows
get one more column. The columns belong to its OUT port, so this is another place. Today (read):

| The change | In a memory graph | In a logged graph |
|---|---|---|
| best-effort | the new object is built beside the old one, the two are exchanged, and `email` restarts with its own object | `Runner::prepares` answers `NotInALoggedGraph`. That is a build that failed: `big-orders` works on with the old text for good, and no retry helps |
| all-or-nothing | the same | it is put back, always |
| `big-orders` has no object, and the log has its data | it is removed and added again | the runner refuses each of these calls, and `big-orders` does not go on before the next process |

`GraphFlow::change_component` refuses a logged graph, because no model says what a component keeps of its data there
(LG2). But such a change is a loss, so it keeps nothing: it is erased first, and there is nothing left to ask. At the
start of a process the flow core does so already for a component with other ports (`begin_again`).

## The tasks, in this order

**1. The flow core gives an erased component another definition** (LG3, LG5), about 40 lines.
   - In a logged graph `change_component` refuses a component of which something is kept, as `remove_component` does
     (`IsNotErased`), and a reader of a port that goes, also one that has data and no object (`ReaderKeepsItsData`). It
     asks `may_move`, as each change of the graph does. `ChangesInALoggedGraph` goes.
   - `Flow::change_in_place` tells the log. For this one component the log does what a removal and an addition do
     together. `left` has it with its last epoch, so the next write leaves no row of it, also none of a port that went,
     and `left` has each connection that went. Its row, its buffers, and the connections of its readers whose port has
     another number now, are as new in `last` and in `disk`, and `accepted` of a source begins at 0.
   - It is right when the flow and the store are those after a removal, an addition and the connections. For a memory
     graph the tests compare so (`removed_and_added` in `tests/flow/in_place.rs`).

**2. The exchange: the erase and the new beginning in one call** (L2, G6), about 100 lines in `world/exchange.rs`.
   - `allows` refuses no logged graph any more, and `RunnerError::NotInALoggedGraph` goes. `tries_the_exchange` still
     does it all on a copy of the flow: there `releases` takes the component, and each reader that loses its port, out
     of the graph.
   - **`prepares` works on a copy, so it needs no room on the line.** Today `takes_a_call` refuses it when the line is
     full. Afterwards it waits only while the rest of another call does.
   - `exchanges`: first all that can be refused, as today. Then the component leaves (`moves`, which takes the hidden
     sender of its notices along), and each reader at rest that loses its port gives up what it has (`gives_up`). All
     else is one new `Rest`: the definition, the connections, the node, the new object, and those readers begin again.
     So no call, push or step comes between, also when the line is full.
   - In a memory graph it is done at once, and nobody is looked at in between (`follows_at_once`, G10), as today. In a
     logged one `definition_changes` comes first, for the names of the writes on the line, and the node keeps its
     `state`, emptied.
   - **The object that is built beside reaches no index before the exchange** (rule 40). In a logged graph it would read
     the rows of the object that works, so `Staged` has a `LaterIndex` there. The node gets the index of the new plan as
     soon as the erase is on the line: not before, because the erase waits for the last session of the old one
     (`Erasure`), and not in the second half, because `gives_index` and the side of a component answer at once.
   - **The record of part 3**: `built_with(&prepared, object, record)`. The write of the new beginning has it, no erase.

**3. The same without an object**, in a logged graph only. `prepares` takes such a component too, and
`Runner::gets_its_place(&prepared)` (a proposal) makes the change, with data or without. The component has its other
plan and inputs then, no data and no record, and waits for its first object. One with an object is refused, and so is a
memory graph.

**4. Has the component something to lose?** `Runner::has_something_of(id)` (a proposal) answers by `holds_nothing` of
the flow core, which refuses other inputs by it. The record does not say it: one that never started has one too.

**5. `WholeGraph::open_erases` leaves the runner**: the record of part 3 does its work.
   - Out: the field; `OpenErases` and its way through `World::planned`, `begins_from` and `follows_at_first`; the
     argument of `whole_graph` in `controller/data_flow/logged.rs`; and what `runner.rs`, `lib.rs`, `beginning.rs`,
     `world/replan.rs` and the docs of `GraphFlow::logged` say of it.
   - `lg3_an_open_erase_is_repeated` and `lg3_an_open_erase_of_a_place_holder_is_repeated` go, with a line each in
     `deleted-tests.tsv`. Part 3 has their case. Others give `tries_next` a name only to have an erased component: there
     that half of the test goes, or the call of task 3 takes its place.

**6. The words**: in `graph-runner/src/lib.rs` "Another object with another plan", the tables "A graph that changes
while data flows" (its row "the same in a logged graph" goes) and "Each call"; the heads of `exchange.rs` and
`in_place.rs`. If the time does not allow all, 5 is left, and you say so.

## For part 5

It needs `prepares` in a logged graph, `built_with` with a record as `built` has it, and the calls of the tasks 3 and 4.
Agree on names and signatures in the first ten minutes. So that `lib/` compiles, `Wired::built_with` gives no record,
and part 5 puts it there. That line and the argument of `whole_graph` are all that you change in `lib/`.

**Not in this step**: a component that keeps its data with another window or way to start (the call of 25 lines that the
plan names), because such a change is a loss; a place holder, whose `gets_its_plan` stays as it is; a model or a rule.

## The tests

| Test | What it shows |
|---|---|
| `lg3_an_erased_component_gets_another_definition` (flow core, `logged_changes.rs`; for `lg2_a_logged_graph_changes_no_component_in_place`) | with data: refused, and nothing changed. Erased: the flow and the store are those of `removed_and_added`, and nothing of a port that went is left |
| the random scripts there, and the run of `stored_form/tests/flow_run.rs` | they make the change too, and a crash comes after it; the lists of what was reached have it |
| `uf2_a_logged_graph_exchanges_an_object_with_its_plan` (runner, `exchange.rs`; for `uf2_a_logged_graph_exchanges_no_object_with_its_plan`) | another port, input, size, window and way to start, with 0, 1 and 3 steps behind. `email` works on with its object, restarts once, and gets each later order once. The run replays (`replays`) |
| `l4_a_crash_at_each_write_of_an_exchange_leaves_a_graph_that_goes_on` | as `l4_a_crash_while_a_place_holder_begins_again_leaves_a_graph_that_goes_on`; after the crash once with the new plan, and once with the old one |
| `l2_nothing_comes_between_the_erase_and_the_new_beginning` | `hold_stored` between them: a push, a command and a second call wait, and none is lost. `prepares` for another component answers while the line is only full |
| `p7_a_reader_at_rest_of_a_port_that_goes_is_erased_too` | and it begins again when it has the port |
| `u40_an_object_that_is_built_beside_reaches_no_index_before_the_exchange` | a call of its index in `initialize` is refused. After the exchange it is not, also for a plan that needs an index for the first time |
| `lg3_a_component_without_an_object_gets_another_place` | with data of this process, of an earlier one, and with none |
| `lg2_who_has_something_to_lose` | built and never started: no. Started, and known from the log only: yes. Erased: no |

`c10_the_notices_follow_the_new_ports` runs in a logged graph too. `lg3_a_record_is_in_the_write_of_the_beginning` of
part 3 gets the exchange as one more way of beginning again.

## Done means

fmt; clippy of `drasi-graph-flow`, `drasi-graph-runner`, `drasi-lib` and `drasi-test-graph` with `--all-targets -- -D
warnings`; `python3 ci/check_code_names.py`; the tests of the first two; `python3 lib/spec/conformance.py` once, 0 known
differences, 0 not allowed; each new or changed test 50 times with 16 at once (`repeat.py`). The long random runs are
the primary's.

150 minutes. Stop then and report where you are. Stop before that when the flow core would need a new action, or a rule
another text. The report: what each write of an exchange has, and what a crash after it leaves; what changed; each new
test with what it said before; your decisions; one line for each thing that you found and left.
