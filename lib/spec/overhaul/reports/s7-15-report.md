# Report of stage 7, step 15 (engineer s7-15), as handed back on 2026-12-31

`ctl/` = `lib/src/graph/engine/controller/`. The step is stacked as `.overhaul/trees/m78-try`.

**Opening moment.** `commit_desired` -> `follow_graph` (takes `snapshot.log`, makes no runner) -> `realize_resources`
constructs the stores -> `log_opens` (one task runs `open_log`, limit = resource construction timeout) ->
`log_goes_on`: log empty, whole graph tried on a throwaway memory runner (what that refuses of one component is
left out, as in a memory graph), then `Runner::logged` -> `dependencies_changed` -> first build. If the store comes
later, one new arm in the event loop does the same. A log that does not open is tried again after 250 ms to 30 s.

**Store plugin (RocksDB):** `fn graph_log_store(&self) -> Option<&dyn GraphLogStore> { Some(self) }`; default `None`.

**Tasks.** 1: `DesiredTopology.log` / `GraphSnapshot.log` (`LogOfGraph`), derived from `graph`, not serialized.
2: the compiler makes the entry; it is in no slot; a merge keeps it. 3: the method above; `ScriptedStateStore` is a
`StateStore` that gives logs only and answers `NotSupported` for indexes. 4: log name = `StorageScope` key of
instance ID + graph ID. 5: `whole_graph(.., open_erases, switched_on)` in `ctl/data_flow/logged.rs`. 6: all Pending,
with the missing store or a need at `graph`; new warning `Concern::LogNotKnownYet`. 7: `Running::calls` and
`Running::has_room`, both over `with_room`. 8: `plan(.., is_logged)` gives no store. 9: `unmet_needs(.., Given {
resources, log })`, one function for the engine and check point 1. 10: `DataFlow::close` = runner, then log; the
store is released after. 11: the memory paths are kept. 12: `used_by`, `not_known`, `compile.rs`,
`builder/query.rs`. 13: three AGENTS.md files and two headers.

**Test permission:** `HostFacts::runs_a_logged_graph` (`lib/src/definition/compatibility/host.rs`, `#[cfg(test)]`,
`pub(crate)`), carried by the builder and `RuntimeConfig` of that instance; its doc says step 16 removes it.

**Calls not through the helper (for step 16):** `remove`, `names_provider`, `leaves` (in `follow`), `disconnect`,
`renamed`, `sender_is_back`, `command` (in `follow` and `FlowView`), `prepares`, `built_with`. `add` and `connect`
do not call it either: on `WaitsForTheStore` the component stays Pending and the event loop calls again when there
is room.

**Tests.** New: 21 (18 in `ctl/tests/logged.rs`; one each in `compile/tests/whole_graph.rs`,
`component_stores/tests.rs`, scripted `state_store.rs`). `t4_a_change_of_the_store_of_the_log_is_refused`.
`m1_a_memory_graph_opens_no_log` uses RocksDB, because the scripted store has no indexes. A restart does not wait
for the store: a component is Running when its `start` returns, so `core.start()` ends first and the graph is
Changing until the store has the write (the test asserts that). First start and stop do wait.

**Not confirmed.** No test for a store that opens slowly past its limit, or that panics in `open_log`. The scripted
store cannot hold the owner record of the orphan pruning; what the pruning reports then was not looked at. Removing
the log's store entry is not refused, as for any store in use today (T3): by the code the components wait and the
log stays open; not tested. Another kind or store for a running graph is undecided. A stop or dispose that waits
long for the store should end as its own time limit; not tested.
