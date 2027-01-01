# Stage 8: what a large graph costs

STEP 8-large: the work to build a graph, to change one component of it and to read its numbers grows with what is asked
for, and not with the square of the graph.

It comes after the steps of 8.6 and of stage 7, step 16b, which change the same functions, and before the sweep (8.3). One
engineer, 150 minutes. Nothing that a host sees changes, apart from the time.

## What was measured (step 8.6-gauges, 2027-01-01, a debug build, in instructions)

| What | 1,000 components | 10,000 components |
|---|---|---|
| to add and to connect all of them in the runner | 12 billion | 1,198 billion |
| the runner's part of `DrasiLib::progress_metrics` for all of them | 0.19 billion | 34 billion |
| one look at all of them for the gauges (made for it) | 0.04 billion | 0.86 billion |

- Each `Runner::add` and each `Runner::connect` makes the graph of the flow anew (`graph-runner/src/world.rs`, `adds` and
  `connect`; `add_component` and `add_connection` in `graph-flow/src/graph_flow.rs`).
- `ports_of` of the runner goes through every connection of the graph for the inputs of one component. `gauges_of`, which
  looks at one component and its readers, has no `sent`, position, name, rate or `slow`.
- Nothing above the runner was measured: the planner, the controller, the publication of a change, the configuration store.

## Tasks

1. **Measure first, through `DrasiLib`**, in instructions (`/usr/bin/time -l`, as Part A of `stage-8-step-6-catalogue.md`
   says): a graph of chains `orders` -> `big-orders` -> `email` with 100, 1,000 and 3,000 components of the kit. The start of
   the instance; one change that adds a chain; one change of a live setting; one stop and one start of a component;
   `graph()`, `status()`, `needs_fixing()` and `progress_metrics()`. A table with the growth of each.
2. **The runner builds its graph once for a change.** Either the flow core changes its graph in place, or the runner takes
   all components and connections of one change in one call. Say which is less code, with your pick, before you write it.
3. **`progress_metrics` and `component_metrics`** ask only what belongs to the component: the inputs of one component without
   a pass over every connection, and the two maps of names built once for a call.
4. **Each place of task 1 that grows with the square**: repair it when it is a few lines. What needs another design is a
   proposal in the report.
5. **One test that holds it**, without a clock: count what grows (the components that one change looks at, or the
   instructions of a phase if that can be counted on both systems) for two sizes, and compare the growth.

A record must cost what it cost before: the bench of the runner, the hop and the chain, at most 0.2 in 100 more
instructions.

## Done means

fmt; clippy of the crates that changed with `-D warnings`; the tests of the flow core and of the runner;
`python3 lib/spec/conformance.py` once; each new test 200 times with 16 at once; the two tables, before and after.
