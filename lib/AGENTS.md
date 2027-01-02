# lib - drasi-lib

This crate is DrasiLib. It runs a Computation Graph of Drasi inside a Rust program: sources bring changes in, continuous queries and other continuous models work on them, and reactions deliver the results.

This page says where things are, which rules a change must keep, and how to check one. The rules of the whole repository are in `../AGENTS.md`, and those of the models in `spec/AGENTS.md`. The head of each source file says how that part works. Here is only what you could break without seeing it.

The example everywhere, in the rules, the models and the tests: the source `orders`, the query `big-orders` that reads it, the reaction `email` that reads the query, the store `disk` and the secret store `vault`.

## 1. What is where

| Place | What it is |
|---|---|
| `src/lib_core.rs`, `src/lib_core/api.rs`, `src/builder.rs` | `DrasiLib`, all that a host calls, and its builder |
| `src/status.rs`, `src/lib_core/api/` | What a host reads: states, problems, the picture of the graph |
| `src/definition/` | Reads a definition (YAML), compiles it into the configuration, and exports it again |
| `src/management/` | Keeps the accepted configuration: the contract of a store, the journal, and the *driver* (`runtime/driver.rs`), the task that makes the graph follow it |
| `src/graph/engine/` | The graph: its components, connections and resources. The *controller* (`controller/`) is the one task that changes it and calls the hooks of the components |
| `src/graph/engine/controller/data_flow.rs` | The one place that calls `drasi-graph-runner`, which moves the data |
| `src/graph/component_type.rs`, `src/graph/component_stores.rs` | What a kind says of its components (ports, needs, what a change loses), and the store of a component |
| `src/application/` | The components of the program itself: its input, its function, a view of results, and two sources about the graph |
| `src/observability/` | Logs, metrics and traces |

Below, `controller/` stands for `src/graph/engine/controller/`, `reconcile/` for `controller/reconcile/`, and `runtime/` for `src/management/runtime/`.

### Some words

| Word | What it means here |
|---|---|
| host | The program that uses this crate |
| instance | One `DrasiLib`, with one graph and one configuration |
| object | The Rust value that does the work of a component. A component can get a new object and keep its data |
| exchange | The new object takes the place of the old one (`controller/switch.rs`). The *switch* of a component is another thing: it turns the flow of its data off and on |
| begin again | A component throws its data away and loads from its inputs, and so does each reader after it |
| publication | The states of the whole graph at one moment. The controller makes one after each step, and who reads the graph reads the last one |
| Changing, Settled | The graph has something to do by itself, or nothing. Settled does not mean that all is well |
| drain | A component finishes the records that wait for it, and then stops |

Four crates are below this one. `../components/contracts/` has the contract between the graph and a component (its module `contract`) and the shared messages. `../graph-runner/` runs the work of the components: tasks, clock, log. `../graph-flow/` has the rules of the data as functions, with no clock, task or I/O. `../core/` is the query engine and has the traits of the stores. A query is a component of the plugin `drasi-continuous-model-query`: no code here builds or runs one.

### The models are the rule

Ten accepted models in `spec/` define the behavior of DrasiLib. The same rules are there in words: `spec/rules/computation-graph.md` (P1, T3, G6 and so on) and `spec/rules/drasilib-as-a-unit.md` (the numbered *unit rules*). When the code and a model disagree, the code is wrong. When you want another behavior, the model changes first, and only with the owner's word (`../AGENTS.md`). One part of a model is out of date: what its head says under "Where DrasiLib differs today" is from before the code was moved to the models.

| You change | The model | Its rules |
|---|---|---|
| The state of a component, hooks, requests, retries, Settled, the shutdown | `component_state.qnt` | P |
| What a graph is made of, what is refused, what waits | `graph_topology.qnt` | K, T, D, V |
| Why a component waits | `dependency_wait.qnt` | W |
| Data between components in a memory graph | `mcg.qnt` | C, S, B, F, M, A |
| The same in a logged graph | `lcg.qnt` | L |
| States and data together; with a log and a crash | `graph_flow.qnt`; `graph_flow_logged.qnt` | G; LG |
| A host's change while data flows | `unit_flow.qnt` | UF |
| What a host is promised: instance, revisions, snapshots, objects of the program | `drasilib_unit.qnt` | the unit rules, as U1 to U8 |
| How a change is carried out and put back | `unit_change.qnt` | the unit rules |

No model says what a query computes, how an update is planned, in which order a change takes its steps, how long something takes, how a resource lives, or what a host's change does while data flows in a logged graph. There the rules below and the tests are the rule.

## 2. How a change goes through

1. **The request.** `DrasiLib::apply` takes a whole definition, or a part to merge into the one that is there (`management::Request`). A shortcut such as `add_source` or `remove_component` makes such a part. Words behind the call say how: `all_or_nothing`, `stop_at_once`, `replace`, `begin_again` (`src/management/request.rs`).
2. **The driver** is one task that owns the configuration. A command that changes the configuration takes its *turn*, and turns go one after the other. One that only reads, or that sets a switch, is answered beside the turn (`runtime/serve.rs`), from the store or from the `Basis` that the driver published last (`runtime/basis.rs`). In its turn the driver compiles the definition against what there is (`src/definition/compile.rs`, `runtime/apply.rs`), checks it, plans the updates (`runtime/update_planning.rs`) and computes the difference (`src/management/change.rs`).
3. **The store.** `Driver::commit_prepared` is the one place where a request is accepted. The store writes the configuration, the journal entry and the receipt in one step (`src/management/store.rs`, `src/management/journal.rs`). Now the change has a revision, and the host has its answer. In the graph nothing has happened yet.
4. **The controller.** `Driver::realize` gives the graph the whole configuration, not the difference. The controller compares it with what it has (`controller/reconcile/preview.rs`) and makes one *pass* (`reconcile/execute.rs`). What leaves or has to stop drains and stops, and its resources are released. Then the graph gets the new configuration in one publication (`reconcile/commit.rs`). Then resources and components are built, updated and started (`reconcile/realize.rs`). A new object is built beside the old one, and the controller exchanges the two in its own loop (`controller/staged.rs`, `controller/switch.rs`).
5. **The runner.** After each change of the graph, `follow_graph` in `controller/data_flow.rs` puts the runner in step with it. Data never passes the controller.
6. **The end.** The driver marks each update, and each erase or other *directive*, in the store when it is done (`complete_updates`), so no later process does it again. A pass that came too early, because something was still under way, is made again after a pause (`Driver::tries_again`). A host waits with `settled(revision)`.

**Best effort** is the default. Each component follows by itself, and nothing is put back. One that cannot follow is Failed, or goes on with its earlier settings, and the list of what needs fixing says why.

**All-or-nothing** (unit rules 18 to 23, 33, 34, 52 to 62). The store takes the change as *open*, and the graph goes on with the configuration from before it. Then each step is a turn of its own: `Driver::next_step` reads from the publication of the graph what is due (`runtime/open_change/steps.rs`), and the graph's half is `controller/open_change.rs`.

- *Prepare:* each new object is built beside, and nothing that runs is touched. The change waits for a part that is absent, and does not fail for it.
- *Apply:* when all is prepared, the store hears first that the apply begins. Then the graph gets the configuration in one step and exchanges the objects. It keeps the old ones, stopped.
- *End:* when no component of the change has a step left, the store gets the end. Only then the old objects are disposed and the removals of the change begin, because nothing brings erased data back.

Meanwhile every other definition is refused (`ManagementError::ChangeInProgress`). Reads, starts, stops and retries go on.

**The put-back** brings an open change back. While the process lives `Driver::put_back` is the one function for every cause: a component of the change failed, the time limit passed, the host called `withdraw`, or the store of a logged graph failed. First the store gets a new entry that reverses the change (`journal::reversal`). Then the graph switches back to the kept objects, gives the earlier settings to each object that took the new ones in place, and takes out what the change added. That brings back the configuration, not the data: a mail that `email` sent stays sent. Until the graph has gone back it still has parts of the change, and the next request meets them: `what_the_graph_can_have` (`runtime/open_change/steps.rs`) says what is ours.

**A new process** takes the store as it is, and carries out what was accepted and is not done. Only an all-or-nothing change that is still open is put back first, before anything is built (`put_back_what_is_open`).

## 3. The rules

Each paragraph says what holds, where the code keeps it, and what shows it. A test that is named without a folder is in `tests/management/`.

### States and requests

- **One state, from one table** (P1). The engine publishes the fields `realization` and `lifecycle`, and `ObservedComponent::state()` makes the one state of them. The table of the states, the moves between them and the hooks in each is `src/graph/component/lifecycle/model.rs`. Its tests compare it with `component_state.qnt`, and `conformance.py` judges each move that any test makes. So a new way through the engine publishes every state on it, also one that is over at once (`controller/observations.rs`).
- **A failure changes no other component** (P3, P4). When `big-orders` fails, `email` stays Running and waits for data. A started component that fails goes to Stopping, its `stop` is called with `StopMode::Abort`, and then it is Failed (`Operations::fail_operation`). A component at rest becomes Failed directly in two cases only, and `publish_failed_at_rest` is the one function for both. Shown by `failures_and_ends.rs`.
- **To wait is not to fail** (P4, T2, W). A component waits for what is absent or does not fit: a name, a resource, a plugin, a need that nothing meets (`DependencyWait`). `email` without its `vault` is Pending, not Failed. A component never waits for a sender that has stopped, has failed or cannot be built, and never for a reader. The change that brings the missing part wakes it. `build_deferred()` says that its build waits for such a change, and `build_queued()` that the graph builds it without one. Shown by `whatever_its_sender_does.rs` and `rules_findings.rs`.
- **Whether a component is to run is one field,** `ObservedComponent::to_run`. An addition, a start, a stop and the start of the instance write it. A failure, a wait, a new object and the stop of the instance leave it as it is (`controller/to_run.rs`). Who decides a start reads it at that moment, with `starts_by_itself`, which also asks whether the instance runs. Shown by `to_run.rs`.
- **Requests** (P9). A request is valid in the states that the model lists, and a refusal names the way out (`status::Fix`). One for what is already so succeeds and changes nothing (`HandleRequest::is_already_so`). For a component that is not built, or that waits, a start or a stop calls no hook: it only records the wish. After a failed creation neither is valid: the way is a retry. A request names the component and not its object, so one that meets an exchange is for the object that comes. Shown by `answers.rs` and `already_so.rs`.
- **The graph tries again by itself, up to `instance.retryLimit`** (P8), and only after a failure that can pass (`FailureDisposition::Retryable`). A request begins the count anew, and so do ten minutes without a failure. `ObservedGraph::own_retry_due` is the one answer to whether a retry is still to come: the status asks it, and so does the driver, which makes the pass. A program can set the number for its own process (`with_retry_limit`), and no store has it.
- **Settled is a promise** (P12, P13). `graph_state` in `src/lib_core/api/state.rs` makes the status and the list of what needs fixing from one publication. When a component stands still, one of two things holds: the graph is Changing, and something ends that; or it is Settled, and a `Problem` names the component with a `Fix` that is valid. So a new reason to stand still needs its `Problem`. Shown by `settled.rs`; the random runs check it at each rest.
- **The instance.** `start` does all of its work whatever fails, ends no failure, and then names each component that is Failed (`DrasiError::PartialStart`). `stop` keeps every object and every failure. `shutdown` has one deadline for all of it (`DrasiLib::shutdown_inner`), still has removed components erase their data (P14), and keeps what it could not finish for the next call. Shown by `drasilib_unit.rs` and `to_run.rs`.

### Objects and hooks

- **Only the controller calls the six hooks** (`initialize`, `start`, `pause`, `resume`, `stop`, `dispose`), **and an object has one place** (P2): the slot of its component (`InstanceSlot`), the operation that calls a hook, or the runner while the component works (`HeldObject::WithTheRunner`). An operation that is cancelled loses no object, because the next one begins with `Wired::recover`. `initialize` is called once for each object, and `dispose` follows it also when it failed. Shown by `tests/lifecycle/` and `new_data_path.rs`.
- **Only a removal erases** (P10). `dispose` is told `Data::Erase` when the component leaves the graph for good, and `Data::Keep` for a new object, a failed `initialize` and a shutdown (`StateIntent` in the engine). A `dispose` that failed is called again with the same word. When a change loses the data, the graph empties what it keeps for the component, and the object is not told. Shown by `erasures.rs`.
- **The type says what a change loses** (G6, unit rule 61), and its answer is the plan (`plan_by_loss`, `management::UpdatePlan`). If nothing is lost, the object gets the new settings. If the object is lost, a new one goes on with the data. If the data is lost, the component begins again. Other ports, inputs or resources lose the data whatever the type says, and the words `replace` and `begin_again` can only ask for more. Nothing else makes a plan. Shown by `running_changes.rs`.
- **A new object is built beside the old one,** which works on meanwhile (unit rules 35 to 43 and 50). The new one opens no store, has no connection, and nobody outside sees it. Nothing comes between the return of the old object's `stop` and the exchange: both are in one operation, with no await between them (`controller/launch.rs`). A build that fails leaves the component as it was (`Problem::UpdateNotBuilt`). When `is_built_beside` in `reconcile/preview.rs` says no, the old object goes first. Shown by `active_and_staged.rs`.
- **An object that refused its settings is not started again** (unit rule 17). Its component is Failed until another definition, or `replace`, gives it a new object.
- **An update is known by its operation, never by its component.** It is given to an object that is there: a build has the newest settings by itself (`reconcile/preview.rs`). It is pending in the store until `complete_updates` marks it. A later change closes it in its own commit (`journal::replaced_operations`), but while a change is open one component can have two. So compare `operation_id` (`InstanceSlot::confirms`, `InstanceSlot::refuses`). Shown by `quick_updates.rs` and `while_an_update_is_confirmed.rs`.

### Data and its loss

- **The rules of the data are not in this crate.** `../graph-flow/` has one function for each action of `mcg.qnt` and `lcg.qnt`. A slow reader, a full buffer, the order at a join and the id of a record are questions for it and for `../graph-runner/`. Here an operation reaches the object of a component and its place in the runner only through `Wired`, so it cannot have the one and forget the other. Shown by `change_while_data_flows.rs`.
- **Who begins again takes its readers along** (B7). They keep their objects and load again, and the flow does that by itself: never plan an update for a reader because of its sender. A sender that leaves and comes back under its name is the same input for the reader (`Awaited::is` in `src/graph/engine/topology.rs`). Shown by `comes_back.rs` and `every_way_it_comes_back.rs`.
- **Data on disk is read only when the settings and the inputs of now made it** (G6, P10). What `big-orders` counted with its earlier query is never read with the new one, also when the process ended between the two. So `src/graph/component_stores/made_with.rs` keeps a record beside the data of each component: its entry, its inputs, and its *beginning*, a mark that a request gives anew (`src/management/beginnings.rs`). Every object gets its store in `component_type::open_store`, which compares the record and empties the data. Every object that gets settings or starts tells the store before (`component_type::tell_store`). The order of an emptying is fixed: the record goes, the data goes, the new record is written, the data opens. So a crash in the middle leaves data without a record, which is emptied again. Shown by `begins_again.rs`.
- **Data that no object can erase.** An erase whose object is gone is done by one that is built only for that (`runtime/erasures.rs`). After each start a background task erases what no component of the configuration owns (`src/management/pruning.rs`). It touches only partitions of this instance, keeps what either configuration of an open change owns, and asks again before each erase, because a component can come back.
- **One step is one transaction** (C6). A store whose indexes do not commit together is refused (`IndexBundle::is_atomic`, asked in `src/graph/component_stores.rs`). In a memory graph a store has only the indexes and the archive of a component. Its state is in memory, and a component that needs it on disk (`Need::StateStore`) waits.

### Names, resources and removals

- **A stored fact names a component by its ID,** so a rename changes one record. Only what a component waits for is stored by name (`ComponentRecord::awaiting`). A name has one component at a time: a new one waits until the one that leaves under that name has gone (`DesiredTopology::waits_for_what_is_kept`). Shown by `a_taken_name.rs`.
- **A removal is never refused** (T3, P5), and it asks for no permission. When `big-orders` is removed, `email` stays and waits for that name. What leaves finishes its work first, and then its readers finish. Until they have, nothing in that line gets a new object and nothing is added before it. Shown by `how_a_change_stops.rs` and `answers.rs`.
- **How a change stops belongs to each component, not to the pass** (unit rule 62). `drain_then_stop` is the default. `Driver::at_once` has those of a `stop_at_once` until their part of the change is done, and no store has it. They are told first and all together (`reconcile::cut_before_the_plan`). The word also holds for an all-or-nothing change and its put-back, for an old object that an exchange stops, and in a child instance. Shown by `stop_at_once.rs`.
- **A clean-up that failed for good holds nothing else back** (P5, unit rule 19). The component stays with its name and its resources until a request (`controller/reconcile/kept.rs`), and the rest of its change goes on and counts as applied. One that the configuration gets back before it has left stays, with its object (`Operations::stay`). Only when its `dispose` has begun it leaves first, and the next pass brings it as a new one (`Operations::leave_first`).
- **The order of a pass** is the list `Rule` in `src/test_support/reconciliation/checks.rs`, and a test fails for each broken one. It follows the connections and the dependencies of resources, never the order of IDs or of a store.
- **A resource outlives the objects that were built with it** (P6). It is built before them and released after the last of them is disposed. Resources can depend on resources (`resource_dependencies`). A change of a declared store that would lose the data of its users is refused: they get a new store under another name (`runtime/update_planning.rs`). Shown by `stores.rs` and `tests/reconciliation/resource_dependencies.rs`.

### The logged graph, and a store that fails

- **One log has all data** (M1, L1). `graph: { kind: logged, stateStore: disk }` chooses it for the whole graph. Then no component has a store of its own, and `DesiredTopology::log` names the store. An instance keeps the choice of its first configuration. Its configuration store must persist, and it takes no object of the program (L5). `src/definition/compile/whole_graph.rs` refuses the rest. Shown by `graph_kind.rs`.
- **The runner begins with the whole definition** (`controller/data_flow/logged.rs`), because its first write erases what the definition lacks (LG3). So a component whose plugin is not installed is given too, as a place holder that keeps its data. Until the log is open every component is Pending and says what it waits for.
- **A call of the runner can have to wait for the store** (L2, LG1), which may be `stepsBehind` steps behind. There is one way to do that. The controller calls through `WithoutRoom::calls` and never waits. An operation calls through `Running::calls`, or asks `Running::has_room` before a call that takes the object. `RunnerError::WaitsForTheStore` is no failure of a component. Shown by `src/graph/engine/controller/tests/logged/room.rs`.
- **Two things wait until the store has the step** (L3): the answer to a push, and a record for a reaction. One answer of the store can stand for several writes.
- **A store that fails is no failure of a component** (L4, LG4). The runner has ended. `controller/begins_anew.rs` stops every object with `StopMode::Abort` and disposes it. Every component is Pending and names the store, and the log is opened again after growing pauses. An open change is put back (`PutBackReason::StoreFailed`). `InstanceStatus::steps_behind` says how much a crash would take back. A log is open as long as anybody has it, so the runner gives it back when its line ends (`World::lets_go_of_the_log`), and nothing that outlives an object may keep the log or an index of it. Shown by `../components/test-graph/tests/logged/`.
- **The switch of a component** (F2, G3) is in no revision, export or snapshot. The configuration store keeps it by ID (`ConfigurationSession::set_switch`), and has it before the graph. In the graph one book has all switches (`Switches` in `controller/data_flow.rs`).

### Observability

- **It counts and never decides.** A series that the registry of metrics refuses is missing, and the log says it once (`GraphTelemetry::register`). A recorder of the host that panics stops no graph, and no tracing adapter that refuses a span does.
- **Each number goes up at one place,** where the thing happens, and each place has one owner. The head of `src/observability/flow.rs` lists them. Never feed a counter from a read of other counts. What goes up and down is a gauge, which a task reads once a second (`GaugeTask`).
- **A counter belongs to the component and not to its object,** so it goes on with the next object. To count a record is to add, with no lookup, no lock and no allocation. Nothing holds a lock of this crate while the recorder is called. Shown by `tests/observability/flow_counters.rs`.
- **A line about a component** for a failure, a retry, a wait or a slow reader is written in `controller/component_log.rs` and nowhere else. It compares two publications. There is no history of events: `watch()` follows the status, and `logs()` the lines.
- **One trace leads from a push to each reaction** (`src/observability/flow/spans.rs`). A record carries a `TraceContext` and never a span, which would stay open until the last reader has the record. The start of a worker is never the parent of its work (`WorkerTelemetry::capture`).

### The definition, secrets and plugins

- **A component comes in by a definition only,** also from code: `Entry` and `Query` write entries, and a shortcut sends a part of a definition. The definition of a builder fills an empty store and no other (`src/management/seed.rs`).
- **A change is refused only for a fault of its own entry** (T1), and the refusal names the place in the definition (`DefinitionIssue`). What is absent waits, so `email` can come before `big-orders`. A merge compiles its own entries, and those of the components whose waits it changes (`match_again` in `src/definition/compile.rs`). Shown by `rules_definition.rs`.
- **Three checks, and the component type answers in each** (`TypeDescription`): the whole configuration before the store has it (`Basis::check_configuration`), each start (`creation::check_start`), and each build (`ManagedCreationCheck`). What the type needs and nothing gives is a wait (`unmet_needs`). Management never builds or opens anything to learn what a component is.
- **Each stored fact is in one record,** and `apply_change(a, diff(a, b)) == b`. A new stored field needs its record in `src/management/change.rs`, and a stored list whose order says nothing is kept sorted. Shown by `src/management/change/tests/`.
- **To open an instance changes nothing in the store** (U1, U2), but for the put-back of an open change. `Basis::stored` is what the store has, and the next entry of the journal leads from it. `Basis::current` is the form that this process uses, with its plugins, and everything else works with that. Shown by `opens.rs`.
- **A key that is gone is refused, never dropped.** `drasi_contracts::definition::REMOVED_KEYS` says what to write instead, for a definition and for a stored configuration (`src/management/removed.rs`).
- **A secret is a reference until the build** (`ConfigurationValue`). Every check before that gets a placeholder (`definition::for_check`), so no store, export, log or error has the value. Shown by `stores.rs`.
- **An object of the program** (`Entry::object`, unit rules 29 to 31 and 44 to 49) has a component type made for it alone, which gives it once (`src/application/supplied.rs`). The graph never builds it again (`Fix::AddAgain`). An instance that persists takes one only with `ending_persistence`, and keeps its configuration in memory from then on (`src/management/keeping.rs`). An object that never reached the graph is dropped by `Driver::release_objects` and nowhere else. Shown by `supplied.rs` and `keeping_ends.rs`.
- **The own components of a host** (`Request::host`) have an owner. No definition sees, changes or exports them, and after each change of the other components they are laid over it again (`src/management/hosted.rs`, `Basis::rehost`). Shown by `host_components.rs`.
- **An isolated component runs in a child instance.** The parent compiles and cleans up for it. The child gets its share of the configuration, compiles nothing, and plans its own updates (`src/management/isolation.rs`). A connection between two groups is refused.
- **Component types come from the builder only** (`with_component`, `with_component_fn`, and `with_plugins` with a `PluginSet`). There is no fallback for a kind that nobody gave.

### The public API

- **A program uses `DrasiLib`.** The graph under an instance is no API. Its types are in `drasi_lib::internals`, which the features `internals` and `test-support` open. What only they call is an error for a host, so run `cargo check -p drasi-lib --lib` too.
- **One picture of the graph** (K1). Everything that a host reads comes from one publication (`GraphRegistrySnapshot`). `DrasiLib::graph` joins it with the accepted definition when it is asked, and nothing keeps the result. No read of the graph asks an object, so it answers on a broken graph too.
- **An answer means accepted, not done.** `settled(revision)` waits for the graph, and `idle()` for the data. Neither polls.
- **Errors.** `DrasiLib` returns `DrasiError`, with a variant for each answer on which a caller acts (`DrasiError::answer`). Keep a cause as it is (`with_cause`, `OperationFailures`), and never put its text in its place. The head of `src/error.rs` has the layers.
- **Results leave through a reaction only:** `application::on_change` for a function of the program, and `application::ResultsView` for the rows as they are now.
- **What this crate never depends on:** the Host SDK, the instance host, a configuration store on disk, a plugin.
- **Everything runs on a current-thread Tokio runtime:** no `block_in_place`. No test guards this today.

## 4. What you may not do

Each line begins with what you may not do, and goes on with what to do.

- **Await the answer to a request directly.** A request that is sent while its receiver ends is never answered and never dropped, so that wait never ends. Use `CommandSender::ask`, `CommandSender::asks` or `Management::request`, which wait with `answer::of`.
- **Wait inside the controller with a plain await.** It is one task, so every component would be held up. Use `drive_reconciliation` (`reconcile/waits.rs`), which goes on with every other event meanwhile.
- **Keep the lock of the instance (`InstanceGraph::lifecycle`) while something is built or started.** `stop` and `shutdown` wait for that lock, so a build that hangs would hold them up. Drop it first, as `Driver::realize` does. A start keeps it until the store has each update as done, so the driver takes it only with `Driver::access_to_the_instance`, which records them meanwhile.
- **Give the graph the accepted configuration (`desired`) while a change is open.** The graph would have the change before it is prepared. Use `CommittedConfiguration::for_the_graph`.
- **Call the runner outside of `controller/data_flow.rs`,** or wait for the store at another place. Two ways to wait overtake each other.
- **Give an object its store, its data or its settings past `open_store` and `tell_store`:** old data then comes back after a crash.
- **Keep a second view of the graph,** or a task that copies it. The two disagree exactly when somebody looks.
- **Poll.** Follow `GraphControl::subscribe_registry` or the status of the driver.
- **Add a retry loop.** The graph has one count for each component, and a second loop hides that it never ends.
- **Add a wildcard arm to `Reads::serve`.** Each new command has to say whether it waits for its turn.
- **Decide by an ID, by the text of an error, or by the order of a map.** IDs are random, so a test passes and a host fails.
- **Take the handle of a worker out of its place before you await it,** or count an `abort` as its end. A cancelled wait then loses the worker, and an `abort` is only a request. Use `drasi_contracts::runtime::workers`.
- **Write `realization` or `lifecycle` by hand in a test.** `controller::publish_state` brings a component into a state on a way that the model has.
- **Make a check pass by changing what it compares with:** a line in `spec/lifecycle_differences.tsv`, a model, an `#[ignore]`, a longer limit.
- **Believe `../docs/reference/`, `docs/developer-guide/` or `docs/computation-graph-maintainers-guide.md`.** They still describe the design before the models. Do not change them either (`../AGENTS.md`).
- **Add a dev-dependency on a crate that depends on this one.** That is a cycle at the next publish (`make check-publish-cycles`). Such a test belongs in `../lib-integration-tests/`, which is out of the build for now.

## 5. Tests and checks

**Where a test goes.** Name a test of a rule after the rule, as in `p4_a_failure_of_a_component_changes_no_other`, so that `spec/overhaul/rule_tests.py` counts it.

| You test | Place |
|---|---|
| What a host sees: a change, a request, a state, an answer | `tests/management/`, through the public API only, with the scripted components of `../components/scripted/` |
| A component or a graph with its data, also a logged one with a crash | The kit `../components/test-graph/`: `TestGraph::from_yaml`, `script(name)`, `logged()`, `restart()` |
| One function of the driver or of the controller, or a moment that no host can hold | A unit test beside it, with `src/test_fixtures/scripted.rs` or `src/test_fixtures/kept_store.rs` |
| The order of the steps of a pass | `tests/reconciliation/`, with `test_support::reconciliation` |
| Metrics, logs, traces | `tests/observability/` |
| The stories of the tutorials, with real queries | `tests/management/stories/` |
| The types of the graph and their written forms; the entry of a query | `tests/graph/`; `tests/queries/` |

Put a new module into one of the programs in `tests/`. A new file at the top of `tests/` links the whole crate once more: only a test that needs a process of its own gets one (`tests/telemetry_scope.rs`).

To test what happens in between, hold a hook or a step with the `Script` of the component, and never use a sleep. `tests/management/unit_replay.rs` makes recorded runs of `drasilib_unit.qnt` on a real instance. Its tables in `unit_replay/left_out.rs` name what it cannot do and where DrasiLib differs, and only a repair takes a row away.

The **random runs** (`../components/test-graph/tests/random_runs/`) mix changes, data, failures and slow readers, and check after each line what a host can see. A seed makes the script, not the order of the tasks, so a failure can need several runs of its seed.

**The commands,** from the root of the repository. Run each through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, and take a warning of it as a fault.

```sh
cargo fmt -- --check
cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings
cargo nextest run --locked -p drasi-lib -p drasi-test-graph  # always both: one alone has other features, and builds everything again
python3 ci/check_code_names.py  # refuses retired words in names, strings and file names
python3 lib/spec/conformance.py  # runs the same tests, and judges every move of a state; one at a time
python3 lib/spec/overhaul/repeat.py <build folder> <program> <test> 50 16  # a new test, 50 times with 16 at once
python3 lib/spec/overhaul/stress.py <out> <runs> <at once> <seed> <test>  # one seed of the random runs, many times
```

- Show a fault with a test that fails before you repair it. A test that passes once says little here, because most faults are in the order of tasks: run it 50 times with 16 at once.
- When a stored or written form has changed, run the tests with `-p drasi-contracts` too: its tests compare the schemas, and `DRASI_UPDATE_SCHEMAS=1` writes them.
