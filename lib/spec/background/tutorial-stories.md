# Stories from the tutorials

*Claude wrote this page for the owner of the design: "I" is Claude and "you" is the owner.*

Each story takes something that a tutorial of `learning-drasi-server` does, and says what the design does in that case, step by step. Read each one and say whether it is what you want. The design here is the rules page (`../rules/computation-graph.md`). The tests of these stories are in `lib/tests/management/stories/`; `../overhaul/plan.md` (step 8.1) says which points the code does not follow yet.

Each story ends with two lines. "Tutorial" says whether the design gives what the tutorial tells the reader to expect. "Checked" says which run of the models confirms the story, and how complete that run is. The last section lists the runs.

Where a story needs a rule that is mine and not yours, the rule is marked "(mine)".

## The short version

- Same as the tutorials: stories 1 to 6, 9, 12 and 14.
- The design differs from what a tutorial says: stories 7, 8, 11 and 13.
- The design says nothing: story 10 (a timer of a query), and what a query computes in every story.
- No tutorial does it, and the design has an answer: stories 15 to 17.

## The graphs

- Getting Started, step 3: `my-postgres` (a source) is read by `all-messages` (a query), which is read by `log-reaction` (a reaction that prints changes).
- Getting Started, step 4: the same, and `hello-world-senders` (a query) reads `all-messages`. `log-reaction` reads both queries.
- High Risk Containers: `k8s` is read by `pod-containers`. `high-risk-containers` reads `pod-containers` and `devops`. `dashboard` and `discord-alerts` read `high-risk-containers`.
- Building Comfort: `building-facilities`, then `room-comfort`, `floor-comfort-level-calc` and `building-comfort-level-calc` in a chain, with three alert queries, a `dashboard` and `console-log`.

## 1. The graph starts (Getting Started, step 3)

1. The three components are added, in any order. Each is built, and each starts because it is to run.
2. `my-postgres` is Running with its switch on. It takes each change from the database and puts it at the end of the buffer of its OUT port.
3. `all-messages` starts from its inputs. It asks `my-postgres` for its current rows, pulls them, and gets the position in the buffer that matches them. The changes from that position come the normal way. None is lost and none comes twice.
4. `log-reaction` starts empty. It takes its position at the end of the buffer of `all-messages` and prints what comes after.
5. A reader that is Running before its sender waits. The graph names why: its sender is not Running. No order of starting is needed.

Tutorial: the same.
Checked: every order of steps, on this graph.

## 2. A reaction is added for a time, and removed (Getting Started, Curbside, High Risk Containers)

1. The user adds a reaction that reads `all-messages` and takes starting data. It is built and started.
2. It pulls the current rows of `all-messages`, and gets the position that matches them. Then it gets each change after that position, once.
3. While it loads, `all-messages` does not wait for it (S3, B5). If the buffer of `all-messages` fills before the reaction has taken its place, the reaction has lost its place: it is in error until a person starts it, and nobody else is held up.
4. The user removes it. It finishes what was waiting when the stop was asked for, stops, and leaves the graph. Its position is gone: no sender keeps a record for it, and none waits for it.
5. `my-postgres`, `all-messages` and `log-reaction` do not change state, and none starts again.

Tutorial: the same.
Checked: every order of steps, on the graph of step 3, with one removal and a new addition of any one component.

## 3. A query is added that reads a query (Getting Started, step 4)

1. The user adds `hello-world-senders`, which reads `all-messages`.
2. It starts from the current rows of `all-messages`, so Brian is there at once.
3. `all-messages` and `log-reaction` go on.

Tutorial: the same.
Checked: every order of steps, on the graph of step 4.

## 4. A reaction gets a new object (Getting Started, step 4)

1. The user replaces `log-reaction`. The old object finishes what was waiting, stops, and is disposed.
2. The new object is built and started.
3. Before the change `log-reaction` is asked what the change loses. If it answers that it can keep its data, its new object goes on from where the old one stopped. If not, in a graph that logs none of its data, the new object begins again: it has no position and nothing of the old object. In both cases `log-reaction` prints nothing for the past: it starts empty.
4. `all-messages` and `hello-world-senders` do not change state, and neither starts again.

Tutorial: the same. The new reaction does not print old changes.
Checked: every order of steps, on the graph of step 4 with one change of the source, with a new object for any one component. With two changes of the source the checker tried every order once (6.2 million states, nine minutes); that run is too long to keep, so the two-change graph now has random runs. The models keep the connections of the graph fixed while data flows, so the change of the reaction's inputs itself is not in this run.

## 5. A source and a join are added (Getting Started, step 7)

1. The user adds `location-tracker`, a source that keeps no rows, and `messages-with-location`, which reads it and `all-messages`.
2. The join starts from its inputs: the current rows of `all-messages`, and nothing from `location-tracker`. So it is empty until a location is pushed.
3. The join of the component takes the next record from across its two IN ports, in the order of Source Time. It waits up to its window for the sender that lags. A record that comes late is still processed, marked late and counted.

Tutorial: the same.
Checked: every order of steps on a graph of two sources and one reader, and random runs on the whole Getting Started graph.

## 6. A change that is refused (Getting Started, step 8a)

1. The user sends a definition that DrasiLib refuses.
2. Nothing changes: no component, no state, no stored configuration.

Tutorial: the same.
Checked: every order of steps, in the model of what a host can rely on. That model has no data. Why this definition is refused is story 7.

## 7. The queries move to a store on disk, and one stays in memory (Getting Started, step 8b)

The tutorial moves four queries to a durable store and leaves the join in memory, in one request.

1. The design has one choice for the whole graph: it logs all of its data, or none. A graph in which some queries are durable and one is not cannot be said in the design.
2. The tutorial says that all five queries are built again and load again, the join too because what it reads began again. The design agrees with that part: a component that begins again makes each of its readers begin again.
3. The tutorial says that the output sequence numbers go on. In the design a component that begins again begins a new epoch, and its numbers begin again inside it. The numbers continue only for a component that is stopped and started, or that keeps its data at a planned change.

You confirmed both points on 2026-12-29 (lines 93 and 97 of the register). The text of the tutorial changes in these two points. I did not edit it.

Tutorial: differs in the two points above.
Checked: not run. The models have no step that moves a graph from memory to disk.

## 8. The server stops, a row is added, the server starts (Getting Started, step 8c)

1. In a graph that logs its data, every step of a component goes to `disk`.
2. The process ends. No component has an object any more.
3. The process starts. Each component is built again and starts. Its new object goes on from what `disk` has: its state, its positions and its numbers (mine). Nothing begins again.
4. `my-postgres` reads the row that was added while the server was down. That is the job of the source.
5. Each query processes that one change. `log-reaction` is given each record once, and only when `disk` has it.

In a graph that logs nothing, every component starts again by its way after the process starts. A join that reads a source without rows is then empty until the rows are sent again, as the tutorial says for its in-memory join.

Tutorial: the same for a graph that logs everything. The tutorial's graph is a mix, which the design does not have (story 7).
Checked: every order of steps, with a crash at any moment, on a source and a reaction, and on a chain of three.

## 9. A stop and a start with a longer chain (Building Comfort, step 4)

1. The same as story 8, on a source, four queries in a chain and a reaction.
2. The alert that was printed before the stop is not printed again: a reaction is given a record only when `disk` has it, and a record that is made again after a crash was given to no reaction before.

Tutorial: the same.
Checked: every order of steps on a chain of three with a crash, and random runs on the Building Comfort graph.

## 10. A timer is pending when the server stops (Curbside Pickup, step 4)

The design says nothing about the time-based work of a query. No model has it.

## 11. A reaction cannot deliver (High Risk Containers)

The tutorial takes the receiver of `discord-alerts` offline. It says that the reaction tries the same change again and stays Running, and that `dashboard` is not affected.

1. The design says nothing about a delivery to the outside. To the graph, `discord-alerts` is a reader that does not take its next record.
2. `high-risk-containers` goes on and puts its records into the buffer of its OUT port. `dashboard` reads them.
3. When that buffer is full, the oldest record goes. `high-risk-containers` never waits for a reader (S3), so `dashboard` gets every change as before.
4. `discord-alerts` had not taken that record, so it has lost its place. The graph fails it (G9): it is Failed, the cause says that it was too slow to keep up with `high-risk-containers`, and the list of what needs fixing names it. The graph does not start it again by itself. Before that, the graph logs that `discord-alerts` is slow (S4), so that an operator can make the buffer larger or give it a query of its own.
5. When the receiver is back, a person starts `discord-alerts`. It starts completely (B6), by its way of starting.

Tutorial: the same while the receiver is away for less than the buffer holds: the reaction tries again, stays Running, and `dashboard` is not affected. It differs after that: the reaction is Failed and a person starts it, where the tutorial says that it tries for ever.
Checked: the tests of this story through the public API, in `lib/tests/management/stories/high_risk_containers.rs`.

## 12. A restart with queries in memory (High Risk Containers, OTel)

1. The graph logs nothing. The process starts again.
2. Every component starts again by its way. Each query loads its rows again, and each begins a new epoch.
3. A reaction that takes starting data gets all rows again. So findings that were reported before are reported as new.

Tutorial: the same.
Checked: every order of steps, in the model of the flow alone.

## 13. Many queries are added to a graph that has only sources (Trading)

The tutorial says that prices wait until every query is Running, so that no query misses an update.

1. In the design a source does not wait for its readers to be Running. It goes on, and its buffer holds what it sent.
2. A query that starts later asks its senders for their current rows, and gets the position that matches them. So it misses nothing, whenever it starts.
3. A reader that starts empty gets only what comes after it took its position.

Tutorial: the same result for the queries. The way is another: the sources do not wait.
Checked: every order of adding and starting, on the small graphs, and random runs on the large ones.

## 14. Readers are removed first, then what they read (Trading)

1. The user removes a reaction, then the query that it read, then the query before it.
2. Each leaves as in story 2. The other queries do not change state.

Tutorial: the same.
Checked: as story 2.

## 15. A query that still has readers is removed (no tutorial)

1. The user removes `all-messages` while `hello-world-senders` and `log-reaction` read it.
2. `all-messages` finishes what was waiting, stops, and leaves the graph.
3. Each reader that is started finishes its work, is stopped, and is Blocked. The graph names why: its producer is not in the graph.
4. When `all-messages` is added again, the readers start again. In a graph that logs nothing, the new `all-messages` begins again, and so does each of its readers.

Checked: every order of steps, on a pair and on the graph of step 3.

## 16. A query in the middle is stopped, and started again (no tutorial)

1. The user stops `all-messages`. It processes what was waiting when the stop was asked for, and stops.
2. `hello-world-senders` and `log-reaction` stay Running. The graph tells them the Graph Time at which `all-messages` ceased. Each processes what was logged before that time, puts its position back, and waits. The graph names why.
3. `my-postgres` goes on. It does not wait for `all-messages`, which has stopped. If its buffer becomes full, the oldest record leaves and `all-messages` has lost its place.
4. The user starts `all-messages`. It goes on from where it was. If it lost its place, this start ends in Failed, with the cause that it was too slow to keep up with `my-postgres` (G9). A second start request ends the error: `all-messages` starts again completely, and so do its readers. This is the same in a graph that logs its data: the buffer of a port has a size there too.
5. Each reader works again when all its inputs are normal.

Checked: every order of steps, on a chain of three with a stop in the middle.

## 17. A query fails (no tutorial)

1. `all-messages` fails. It stops at once, without a drain, and is Failed.
2. Its readers stay Running and wait, as in story 16.
3. The graph tries `all-messages` again by itself, up to the number of retries. When it is back it goes on from where it was.
4. After the last retry it waits for a request, and the list of what needs fixing names it.

Checked: every order of steps, on a pair and on a chain of three.

## The runs

The full run and the broken-rule tests of eight models ran in the night of 2026-12-29 to 2026-12-30, after the models took the nine answers of 2026-12-29 (lines 92 to 100 of the register). The other lines are of 2026-12-29, before the answers, and each says so. The commands are in `drasi-core/lib/spec/README.md`. Each quoted line is the last line that the runner printed.

Every order of steps, on the small graphs (`check.py`, the model checker):

- "1344 of 1344 checks as expected, in 543 runs of the model checker (69 min 53 s)". This run was made after the models took the nine answers. The run before them, with the rules for a full buffer and a slow reader and rule L6, had 1,313 checks, and all passed.
- The tutorial graphs in it: `tutorial_chain` (Getting Started, step 3), `tutorial_triangle` (step 4, with one change of the source) and `tutorial_containers` (High Risk Containers, without the alerts).

Random runs on the large graphs (`simulate.py`). A random run tries many orders of steps, not every order:

- "15 of 15 lines as expected (45 min 14 s)". This run was not made again after the nine answers: these graphs are of the join of the states with the flow in memory, and the answers changed only comments in that model. It was made after the models took the rules for a full buffer and a slow reader, with every graph at the same time (`--jobs 15`). All 15 lines passed in one run of the runner. The longest line took 45 minutes of the hour that the runner allows (the whole Getting Started graph). The run was not made again after rule L6: that rule is of the logged graph, and these graphs are of the memory graph.
- The graphs and their counts: the whole Getting Started graph (`tutorial_getting_started`, 20,000 runs of 400 steps), step 4 with two changes of the source (`tutorial_triangle_two_changes`, 20,000 runs of 300 steps), High Risk Containers (`tutorial_containers`, 20,000) and with the alerts (`tutorial_containers_with_alerts`, 20,000), Building Comfort (`tutorial_building_comfort`, 10,000), Curbside Pickup (`tutorial_curbside`, 5,000) and the OTel graph (`tutorial_observability`, 3,000).

Does a check notice a broken rule (`mutants.py`, 311 tests in ten models)? Every one is noticed. Eight lines are from after the nine answers. The lines of the flow in memory and of what a component waits for are of 2026-12-29: nothing of the answers reaches those two models.

- The join of a host's change with the flow: "6 of 6 changed models fail as expected, 0 still hold, 0 errors (0 min 16 s)".
- The join of the states with the flow: "14 of 14 changed models fail as expected, 0 still hold, 0 errors (0 min 38 s)".
- The join of the states with the logged flow: "8 of 8 changed models fail as expected, 0 still hold, 0 errors (0 min 26 s)".
- A change of a host: "35 of 35 changed models fail as expected, 0 still hold, 0 errors (0 min 57 s)".
- DrasiLib as a unit: "68 of 68 changed models fail as expected, 0 still hold, 0 errors (1 min 31 s)".
- The flow in memory: "53 of 53 changed models fail as expected, 0 still hold, 0 errors (1 min 26 s)".
- The logged flow: "16 of 16 changed models fail as expected, 0 still hold, 0 errors (0 min 31 s)".
- The states of a component: "48 of 48 changed models fail as expected, 0 still hold, 0 errors (0 min 57 s)".
- What can connect to what: "49 of 49 changed models fail as expected, 0 still hold, 0 errors (0 min 51 s)".
- What a component waits for: "14 of 14 changed models fail as expected, 0 still hold, 0 errors (0 min 30 s)".

The rules page against the checks (`rules.py --check`), after the nine answers: "92 rules on the page: 83 with a check, 9 without", "the page and the models agree".

Not run: the comparison of the code with the state model (`conformance.py`), because no code changed. The `typos` tool is not on this machine.
