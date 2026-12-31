# Old path, steps 5 and 6: the life of a component, resources and the graph as data

Your name: `op-life`. Your tree: `<work>/.overhaul/trees/te/drasi-core`.
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te` (new: the first build takes some minutes).

Read `<work>/.overhaul/briefs/old-path-common.md` first: it is part of this brief.

Your steps are rows 5 and 6 of section 4.1 of the survey, in that order. Steps 1 and 2 are done and are in
your tree: read how `lib/tests/management/drasilib_unit.rs` and `larger_graphs.rs` were exchanged, and do it
the same way.

- **Step 5.** The life of a component through DrasiLib and not through `Graph::builder`: `lib/tests/lifecycle/*`
  and `lib/tests/reconciliation/{controller, addition_control, reconciliation}`. 37 tests by the survey: about
  14 are written again on the new path, and about 23 are deleted because a test of the new path says the same.
  For each deletion the common brief's rule holds: read both bodies, and name in `deleted-tests.tsv` the test
  that says it. A rule of the page whose only test is here keeps a test.
- **Step 6.** Resources and the graph as data: `lib/tests/reconciliation/{deferred_dependencies, deployment,
  resource_dependencies}`, `lib/tests/graph/{graph_entities, topology, inspection, component_identity,
  component_graph_conformance}`, `lib/tests/observability/graph_observability`. 55 tests.

Take care with: the owner's rule for tests of a bare engine: a test may build a graph directly when that has a
purpose, and no effort goes into a case that no host can reach (a second run of a graph, for example). So a
test that only a bare `Graph::builder` can reach is not written again: it goes, with its line and the reason
"no host can reach it". A test of the picture of the graph (entities, topology, inspection) keeps what it
asserts about the picture; pipes in a picture are step 27 and stay.
Six tests in the tree are ignored as findings (their reason starts with "finding"): leave them.

Budget: 150 minutes for each step. After step 5 send `main` one line (SendMessage): the counts, and the
findings so far. If step 5 takes more than 150 minutes, stop after it and report.
