# Survey for stage 7: the logged graph, against the code of today

You are `s7`. You READ and you write ONE file: `<work>/.overhaul/surveys/stage-7.md`.
You change no other file, build nothing, run no test, commit nothing, install nothing, never run `sudo`,
never start TLC, `check.py` or `mutants.py`. Budget: 90 minutes.

Read the tree `<work>/.overhaul/trees/base-m25/drasi-core` (a frozen copy with no `.git`). Other engineers
change other copies at the same time; do not read their copies.

## Why

The owner of the design decided: a graph is a memory graph or a logged graph, as ONE choice for the whole
graph. In a memory graph no change data is kept on disk. In a logged graph every record is written first,
through one line of writes, and after a crash the graph is as the store has it. Components are the same in
both: "the split is about what the graph infrastructure seamlessly provides the components". The models are
the rule (`lib/spec/lcg.qnt`, `lib/spec/graph_flow_logged.qnt`; in words: `lib/spec/rules/computation-graph.md`,
the rules L1 to L6, LG1 to LG6, M1, A15, A16 and what names `disk`). The flow core (`graph-flow/`) has the
logged graph since stage 3 of the plan, with tests that replay runs of the models. Nothing above it does:
the runner (`graph-runner/`) and DrasiLib (`lib/`) run a memory graph only. Stage 7 of
`lib/spec/overhaul/plan.md` puts the logged graph under the engine. Engineers will get one step each, in a
copy of the tree, with one writer for each set of files. They need a step list that is true to the code. That
list is your product.

## Read first

1. `lib/spec/rules/computation-graph.md` (all; the logged graph and what the page says is in no model), the
   headers of `lcg.qnt`, `graph_flow_logged.qnt` and `unit_flow.qnt` (each lists where DrasiLib differs), and
   `lib/spec/README.md` (Status: what no model covers, for example a change of a host while data flows in a
   logged graph). `lib/spec/rules/decisions.md` for the owner's words (search "logged", "lcg", "disk", "crash",
   "One line of writes", "Each log, own readers", "Steps", "Refuse it"); never propose again what a line of it
   replaced.
2. `lib/spec/overhaul/plan.md`: stage 7 (7.1 to 7.5), stage 3 (3.5, 3.6: what the flow core has), stage 6
   (the steps and "What the models do not decide": the switch in a logged graph), section 7.3.
   `lib/spec/overhaul/choices.md`: every choice that names the logged graph, the store, an epoch or a
   restart of the process (search "logged", "epoch", "crash", "restart of the process").
3. `lib/spec/overhaul/call-sites.md`: what a host and an author write for a logged graph (the key `graph` of
   the written form, `with_graph` on the builder, `.logged()` and `restart()` of the test graph, the scripted
   store). The owner's rule is "show the call site before building an API": each new thing is built as that
   page has it. Say where the page has no call site for something that the rules need.
4. The code: `graph-flow/src/` (the log as a parameter of the flow: which trait or type a caller gives, what
   it must keep, what a crash and a restart are there, and the tests under `graph-flow/tests/`);
   `graph-runner/src/` (where the runner makes the flow, the clock, the steps of a component as one
   transaction, the stores of a component, a push of a source and the hand-over to a reaction);
   `lib/src/graph/engine/controller/data_flow.rs` and `lib/src/graph/component_stores.rs`; the state stores
   (`components/state-stores/*`, the traits in `core/` and `drasi_contracts`) only as far as the line of
   writes needs them; `components/scripted/` and `components/test-graph/` (what the kit has for a store that
   ends the process at a chosen write); the definition (`drasi_contracts::definition`, `REMOVED_KEYS`: the
   keys that wait for a logged graph); what is left of the older durability
   (`ComponentRecovery`, `SharedStorageGroup`, `lib/src/graph/recovery*`, `lib/src/graph/pipe/qos*`), which
   steps 23 to 27 of the removal take out: say what of it stage 7 must NOT keep and what it can learn from.
5. `<work>/.overhaul/surveys/stage-6.md` and
   `<work>/.overhaul/surveys/old-path-removal.md` (section 4.2):
   say for each of your steps which removal steps (23 to 30) and which steps of stage 6 (4 to 14) must be
   before it, which can run beside it, and which it should wait for to avoid work that is thrown away.

## What the survey says

For each of: M1 (one choice for the whole graph, and L5: a logged graph refuses a component that the host
hands over as an object), L1 and L2 (the one line of writes, each step whole and in order, and how far the
store may be behind), L3 and A15 (the two edges: a push of a source is answered "accepted" only when the
store has it; a reaction is given a record only when the store has it), L6 (a push that would drop a record
that the store does not have waits for the store), L4, A16 and LG1 to LG6 (a crash and what the graph is
after it; a new object of a component that stayed goes on from what the graph kept; only a removal erases),
the id of a record and its epoch across a restart of the process (C9), the starting data and the complete
restart in a logged graph, and each other difference in the headers of the two models:

- **The rule**, in one or two plain sentences, with its rule numbers.
- **Today**: what the code does, with file and function. Say "nothing" where there is nothing. For the flow
  core, say exactly what it already does and what it asks of its caller.
- **The gap**, as a list of things to build, change and remove.
- **The call site**: the lines of the page that a host or an author writes for it; where it cannot be built
  as written, or is missing, say so exactly.
- **Tests**: the names of the rule tests to write (`l1_…`, `l3_…`, `lg2_…`, `m1_…`, `a15_…`), each in one
  line, through the public API with the scripted components or the test graph, and which action or property
  of the model each one follows. The crash tests of 7.4: how one script is run once for each write, and what
  is compared after the restart.

Then:

- **The store.** What the line of writes needs from a store, said as an interface in words (not code): what
  is written in one write, what is read at a restart, what "the store has it" means, what may be behind.
  Which store of the tree can give it today (the memory store for tests, RocksDB, Garnet), and what each
  lacks. Whether the stores of the components (indexes, archive, state) and the log of the graph are one
  transaction or two, as the rules say it and as the code could do it.
- **Steps.** A table: step, what it does, files it writes (a set that no other step of the same round
  writes), rough size (lines, tests), what must be before it, what can run beside it. A step is work for one
  engineer for two to four hours. Say which step is first and why, and the longest chain.
- **What the models do not decide.** Each open point in one paragraph, with the answer that follows from the
  models or the owner's recorded words where there is one, and "no answer in the models" where there is none.
  Do not invent an answer, and do not propose a change of a model: a model changes only with the owner's yes.
  The points already listed in the plan (the switch in a logged graph; the identity of a component's data
  across processes; whether a user's call returns only after `disk` has the request) belong here with what
  you found.
- **What I could not confirm.** Plainly.

## Form

Plain English, short sentences, no line numbers of code in running text (file and function names instead),
at most 500 lines. Use the names of the running example where an example helps (`orders`, `big-orders`,
`audit`, `email`, `disk`). Report only what you read: for each claim about the code, the file and the
function. Your final message is at most 25 lines: the first step you propose, the number of steps, the three
largest risks, and the open points by name.
