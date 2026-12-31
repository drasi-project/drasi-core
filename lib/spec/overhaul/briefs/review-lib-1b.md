# Review of the wiring: DrasiLib's controller on the new runner (slices 1a and 1b)

You review. You change no file of the repository and run no build. You read a FROZEN copy, because a writer is
changing the live code: `<work>/.overhaul/review/lib-1b/`
(`lib/src`, `lib/tests/management/new_data_path.rs`, `lib/tests/support`, `graph-runner/src`, `contracts/`,
`scripted/`, `lib-AGENTS.md`). Line numbers in your report are those of the copy. Your one output file:
`<work>/.overhaul/reports/review-lib-1b.md`.

## What was built

DrasiLib is a Rust library that runs a graph of components (sources, continuous queries, reactions). Its data
path was cut out and is being replaced. Two steps are done:
- 1a: a host registers a component type of the new contract (`DrasiLibBuilder::with_component::<C>()`); the
  controller builds the object and calls its six hooks (`lib/src/graph/component_type.rs`, `NodeObject::Component`
  in `lib/src/graph/engine/node.rs`).
- 1b: the new runner (`graph-runner`) is inside DrasiLib's graph, so data flows between such components. One new
  file calls the runner: `lib/src/graph/engine/controller/data_flow.rs` (593 lines). It is called from `deploy`,
  `reconcile/commit.rs`, `launch.rs`, `drain.rs`, `completion.rs` and `Graph::dispose`. The slot of a component
  holds `HeldObject` (`New`, `Back`, `WithTheRunner`).
The runner tells a controller exactly what it must call and in which order: "the controller's list" in the
documentation at the top of `graph-runner/src/lib.rs`. READ THAT LIST FIRST. It is the specification of this
review, together with the rules page `<work>/drasi-core/lib/spec/rules/computation-graph.md`
(rule ids P, K, T, D, V, W for the plumbing; C, S, B, F, G for the flow and the two together) and the state model
`drasi-core/lib/spec/component_state.qnt`. The running example in every text: a source `orders`, a query
`big-orders`, a reaction `email`.

What is known to be open (do not report these as findings; slice numbers are later steps): starting data is
refused for now (slice 4); a connection between a component of the older form and one of the new contract is
refused (slices 8 to 10); the hook `stop` after a failed start or an aborted recovery still gets a drain (slice
2); a step that never ends makes `shutdown()` wait for the drain limit and return an error that does not name the
component (slice 2); `keeps_data` is always false (slice 3); a rename leaves the old name in the runner (slice 3);
no flow setting is read from the definition (slice 4); no stores or secrets (slice 5).

## What to look for

a. **Every call of the runner against the controller's list.** For each of add, connect, graph_side, built, runs,
   pauses, stops, rests, object_gone, leaves, remove, recover, close: where the controller calls it, whether the
   order matches the list in every path (start, stop, failure, exchange of an object, removal, shutdown), and what
   the controller does with EACH error and each answer (`NotStarted`, `Failed`, `WorkEnded` with a damaged object,
   `Closed`). A call that is missing in one path, made twice, or whose error is dropped, is a finding.
b. **Being cancelled and racing.** A task of the controller that is cancelled between two calls of the runner; a
   time limit that ends a wait while the runner still has the object; the one task that reads the runner's events
   and puts them into mailboxes (an event for a component that has left, a full or closed mailbox, an event that
   arrives before the controller knows the object is with the runner); locks held across an `.await`; the order of
   `rests` and the hook `stop`; a second `stop()` or `shutdown()` beside the first. For each: can an object be
   lost, used twice, disposed twice, or left with the runner for ever? Can `stop()` or `shutdown()` hang?
c. **What a host is told.** The state changes that DrasiLib publishes for a component of the new contract against
   the state model: is there a path that publishes a state the model does not allow from the one before (for
   example Running after Failed without a start, or Stopped while the work has not ended)? When `email` fails, do
   `orders` and `big-orders` stay as they are (P13)? Is every refusal at `build()` given with its place and in
   words a user can act on?
d. **The tests in `new_data_path.rs`.** For each test: would it fail if the behaviour in its name were wrong?
   Name the weak ones (a wait that passes on a timeout, a count that cannot be wrong, a check of the hooks where
   the answer of the call was meant). Name the paths of a. and b. that no test reaches.
e. **Leftovers and duplicates.** Code of the controller that the cut of the old data path or these two steps made
   dead or doubled (two ways to do one thing, a branch no component can reach, a stand-in that stayed, a comment
   that describes the old data path as if it were there). Temporary code that is not marked with the slice that
   removes it.
f. **Easy to get wrong later.** A place where the next writer (failures, changes of a running graph, the three
   ways to start) will most likely break an order or lose an object, and the smallest change that would make the
   mistake impossible to write.

## The report file

A table of findings first: number, kind (wrong / can hang or lose an object / breaks a rule / weak test / leftover
/ hard to use / small), one line, place (`file:line` of the copy), the rule or the item of the controller's list
it breaks. Then each finding with: the path that leads to it step by step, what a host would see, and the
smallest fix. Say for each whether you are SURE (you followed the code) or it is a SUSPICION (say what would
settle it). Do not pad: a section with nothing found says "nothing found" and what you read. End with "what I
did not read".

Rules: read only; no cargo; no edits outside your report file; plain words and short sentences in the report;
report only what you read yourself. Your final message (at most 30 lines): the count by kind, the five findings
that matter most with one line each, and what the next step (failures and ends) must fix first.

Budget: 75 minutes.
