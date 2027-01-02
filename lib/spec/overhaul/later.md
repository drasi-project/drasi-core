# Known, and not repaired now

The owner on 2027-01-01: "stay focused on the planned implementation and do not let agents go off down obscure rabit
holes that are not majorly related to the plan". So each finding that the plan does not need is one line here. Nobody works
on a line of this page before Gate A, where the owner sees it and decides. "Ran" means that somebody made it happen; the
others were found by reading.

A line leaves this page only when a planned step repairs it on its way, or when the owner asks for it.

## What a host could meet

| What | How often | Where it is described |
|---|---|---|
| `orders` loses the OUT port that `big-orders` reads, and the `stop` of `big-orders` fails for good: the change never ends until somebody retries (ran) | rare: a failure for good at the same moment | the review of 8.2-engine-3b, 3.1: `Build::Ready` in `switch_goes_on` (`controller/switch.rs`) |
| `start()` and `start_component` call a wait for a missing OUT port a failure. A wait for a missing sender is answered as a wait (ran) | when a port is missing at a start | the same review, 3.2: `graph/runtime.rs`, `lib_core.rs` |
| `orders` comes back with its own ID and another buffer size: it is CreationFailed (ran) | rare | the same review, 3.5 |
| `needs_fixing` names `Retry` for a component that waits for the clean-up of its resource, and that retry is refused (ran) | rare | `briefs/plan-8-2-name-waits.md`, task 7 |
| `apply_snapshot` without a revision is refused when another change comes in between | rare | the same, task 9 |
| `settled()` comes back while a bootstrap provider still starts (ran) | short moments | the same, task 10 |
| `start_component` answers that it waits, and does not say for what, while the store of a new object opens slowly (ran) | slow stores | the same, task 11 |
| A component is stopped and started for nothing when a change that it waited for was taken back | rare | the same, task 6 |
| A preview says that nothing is lost, although a new object comes, after an object had refused a setting and then failed to stop | rare | `briefs/plan-8-2-late-settings.md`, task 4 |
| The word `begin_again` or `replace` of an earlier change is forgotten when an all-or-nothing change comes meanwhile | rare | the same, task 6 |
| A live setting in an all-or-nothing change that also takes the sender away stops and starts the component (ran) | rare, no data is lost | the same, task 8 |
| A component whose ports cannot be read is not in the data flow, so it has no series of what it does. A `stop` that returns an error leaves the component Stopping, and that series says `stopped` | rare | step 8.6-gauges |
| A `settings_changed` that never returns holds a component that works for as long as nobody stops it. At rest it has a limit (ran) | a fault of an author | the same, task 9 |
| A component that failed in an open change stays Failed when an earlier change gives it another sender (ran) | rare | `briefs/plan-8-2-repairs-engine-4b.md`, task 9 |
| The stream of starting data is read after the `dispose` of its object (once in 229 random runs) | rare | the same, task 11 |
| `orders` is away, `big-orders` gets a setting with which it begins again, and its store does not open at first. When `orders` is back, `big-orders` runs, nothing needs fixing, and it gets no order (ran) | rare: two things at once | the review of 8.2-quick-updates |
| During an all-or-nothing apply, a person's `start` can start the old object of `big-orders` once more, although its new one is built. It ends well | rare | the merge of 8.2-quick-updates |
| The controller spins while an object is told `dispose` a second time and another update comes meanwhile; it ends with that call (ran) | rare | the same review: `controller/switch.rs`, about 156 |
| A change back to the settings of a component that failed makes no new object | rare | `briefs/drafts/stage-6-management-repairs.md`, D7 |
| An object that never got its place comes back with the wrong index; an old object can still call the index; a best-effort change of a resource loses an index in memory | rare: a store that does not open | `briefs/plan-8-2-index.md` |
| After a refused setting and a `stop` that passes at the second try, `needs_fixing` does not name the absent `orders` | rare | the corrections of 8.2-engine-3b: `reconcile/execute.rs`, about 588 |
| A reader that is Failed as too slow is not named for a missing port too | rare | the same: `lib_core/api/state.rs` |
| A preview does not name a component of a child instance whose sender changes | isolation groups | the same: `update_planning.rs`, about 839 |
| While `orders` is away, a reader that is given another port of it gets its new object only when `orders` is back. Nothing is lost | rare | the same |
| A component is removed in the moment in which it has two objects, and the last one is not told to erase. The other one is | rare | `briefs/plan-8-2-repairs-engine-4b.md`, task 10 |
| A component fails after an all-or-nothing change has begun to be applied and before it has its settings: the change is put back at once. The model waits for its retry | rare, and stricter than needed | `briefs/plan-8-2-late-settings.md`, task 3 |
| A component that is paused and then removed loses what waits for it, also with drain-then-stop: in the flow core no paused component finishes (G4). By reading a host does not get there, because a pass that pauses a component also drains it or lets it go on | not known | step 109-flow: `More(1)`, `Create(0)`, `Pause(1)`, `Follow(1)`, `Remove(1)` in the scripts of the flow core |
| The configuration store takes a switch and its answer is lost: `set_flow` says that the switch is as it was, and the next instance has the new one | rare | the review of stage 7, step 16b, part 2: `management/runtime/serve.rs` |
| A host with IDs that it can predict removes a component and adds one of the same name later: it has the same ID, so it comes with its switch off | rare; it belongs to the owner's answer on the switch | the same: `Switches` in `controller/data_flow.rs` |
| `orders` is paused by a host's command and then removed without having run again: `email` waits for `big-orders`, its reader, until `orders` is back | rare: only the instance host pauses so, before its own end | the review of step 109-flow: `Joint::pauses` in `graph-flow/src/graph_flow.rs` |
| `orders` was removed, `big-orders` is Blocked, and `email` goes on with `rush-orders`. After a restart of the process `email` waits for `big-orders` and gets nothing more of `rush-orders` until `orders` is back. No record is lost by it alone (ran in the model) | each restart in that state; only a logged graph | the same. The code follows the model (`awake` in `lcg.qnt` empties `leaves`), so the model would change first |
| A removed component cannot be built any more, because its plugin is gone, for example: its partition stays on disk as long as its erase is open | costs disk space | the review of 8.2-erase: `management/pruning.rs`, about 271 |
| A change waits for the failed clean-up of a component that stays, and an erase is open at that moment: the graph is Changing until a person retries | two things at once | the same |
| An `apply` can be refused with the error of an earlier pass | rare | step 8.2-name, part 2a; `management/runtime/driver.rs` |
| A component gets an absent sender while its `start` takes more than 10 s: it then runs without that sender until the next change | slow starts | the same |
| An error that only says "too early" is lost when a clean-up fails at the same moment, and the change is then an error | two things at once | the review of the same step: `underlying` in `graph/engine/error.rs` |
| While an all-or-nothing change is open, the pause before a new look stays at 100 ms and does not grow | costs a little work | the same step |
| A start of a component that is being removed is refused with the advice "start it" while its `stop` runs, and with "nothing is needed" while it is paused. Neither helps: it will be gone | short moments | step 107-code and its review |
| A stop of one component takes back the whole start of the instance when that still waits in the queue: `core.start()` answers with an error, although the next pass starts everything | a very short window | the review of step 107-code: `supersede_queued_starts` |
| A preview of an all-or-nothing snapshot with other IDs does not say that the change would be refused | a snapshot with other IDs | the same |
| What a component keeps outside stays there, when the component left in an earlier program and the configuration has the provider or the store that it used in another form now. The log names it at each start | rare | step 8.2-erase |
| A component that comes back after its clean-up had failed for good answers a retry with an internal error (ran) | rare; part of 8.2-name, part 2a, point 3 | step 8.2-erase |
| A component waits, goes to another store and comes back: its data is emptied, although nobody has touched it | rare, the data is made again | step 6-C1 |
| With a configuration in memory: a component leaves while its store refuses everything, and its ID comes back in a later process with the same settings. It finds its old data | rare | step 6-C1 |
| Garnet: the first opening of a component reads all keys of the server within the 5 s of a build. With many millions of keys a component may never be built | large servers; stage 10 repairs it with the other work on Garnet | the review of step 6-C1 |
| Two programs without an ID of their own on one RocksDB folder: the second opens nothing while the first runs, which is right, and the cause does not say that another process has this instance | a mistake of a host | the same review |
| A store that fails is named by each component that waits for it, and not once for the whole graph | only a logged graph | `briefs/stage-7-step-16c-2.md` |
| The first request of an instance without a configuration is a merge with `graph: logged`: it is refused because of a "first configuration" that is not there. After a host's own change as the first request, a logged definition is refused too | rare; only a logged graph | the review of stage 7, step 16c, part 1: `not_as_stored`, `check_context` |
| An all-or-nothing change brings the missing entry of the store `disk` and is put back: the entry goes, although the log may have begun (T4) | rare; only a logged graph | the same: `write_put_back` |
| An all-or-nothing change adds a component, and another accepted change has added it too: a put-back takes its rows away | rare; only a logged graph | stage 7, step 16b, part 3 |
| `big-orders` gets a setting that loses its data, and the old setting comes back before the new object is there: the answer says that the data goes, and the count goes on. A memory graph begins at 1 | rare: two changes within one build; only a logged graph | the review of stage 7, step 16b, part 3 |
| `big-orders` gets a setting that keeps its data and waits for `vault`. Meanwhile `orders` leaves and comes back, and the process ends: `big-orders` counts from 1, although nothing was to be lost | rare: three things at once; only a logged graph | the same: `launch.rs`, `record_is_new` |
| A newer plugin of `big-orders` has one OUT port more, or lacks one that nobody reads: at the next start its data is erased and it begins again, although no host asked for a loss | after an update of a plugin; only a logged graph | `choices.md`, "A sender whose kind lost the port that a reader reads"; `with_other_ports` in `graph-flow/src/log.rs` |
| A component of a logged graph that had no plan at the start goes on only in the next process: also when a new definition repairs it at once, and when it was removed and is back under its ID. Its cause says so. A reader that was refused for a port of it keeps that cause as long | after an update of a plugin that refuses the stored settings | `Places::holds_places` in `controller/data_flow.rs`; the runner can do it already (`Runner::gets_its_plan`) |
| The plugin of a bootstrap provider is missing at a start: its reader is not built, also when it has loaded long ago (K2 and P4 let it run). Nothing is lost. A memory graph does the same | a plugin that is missing | `without_a_plan` in `controller/data_flow/logged.rs`; the test `lg2_a_reader_of_a_provider_without_a_plan_keeps_its_data` |
| Two plugins at once have a fault that only the runner of a logged graph sees: the whole graph waits and says why. Nothing is lost | rare: two things at once | `makes_the_logged_runner` in the same file |
| `audit` joins `orders` and `payments` with a window, and the program restarts. `audit` works before `payments` does, so what waited in its log is processed at once, and a payment with an earlier time comes late. It is delivered, marked and counted | at a restart, when a sender starts later than the join; nothing is lost | the models have it so too: nobody waits for a sender that does not work (S1, A11). C5 speaks of one window for a sender that comes back with the join. A change begins in the models |
| One change gives `big-orders` settings that must wait (`vault` is absent) and gives its sender `orders` other ports: what the preview says can differ from what then happens | rare: two things in one change | `git show b85156708:lib/spec/overhaul/status.md`, row "stage 6, step 6, a correction", (1) |
| `big-orders` has its index in `quick`, a store in memory, and waits with new settings for the store `disk`, which is absent. When `quick` leaves in that time, the old object goes on with it. With every other store the object goes first (P6) | rare: two things at once; the object only works longer than it should | the same row, (2) |

## What only we meet

| What | Where it is described |
|---|---|
| Three tests depend on the load of the machine: a limit of 100 ms, a test of speed with 40 components, a count of builds | `briefs/plan-8-2-unsteady-2.md` |
| A graph of 10,000 components costs the runner a hundred times as much as one of 1,000 | `briefs/stage-8-large-graphs.md` |
| Exceptions in the properties of the models that no instance reaches, and random runs of a model that end early | `briefs/model-evidence.md` |
| The random runs do not take a port or a provider away, and do not stop and start the instance | `briefs/plan-8-2-wider.md`, parts 1b and 3. Part 2 (all-or-nothing) goes into the one step of random runs at stage 8 |
| Four places of the controller that publish a failure at rest and that no host reaches, and the guard for them | `briefs/plan-8-2-repairs-engine-4b.md`, tasks 3 to 6 |
| With a rename before the delete, an erase in the RocksDB store would be one step, and the record of a component's data could lie beside it: two kinds of partition less | step 6-C1 |
| A test sends its order a moment before `big-orders` has its place, and passes only because `big-orders` is ready first (`order_reaches_email` in `controller/tests/staged.rs`) | step 6-C1 |
| `ask` in `sqlite-common` and `request` in the Host SDK can wait for an answer that never comes | `plan.md`, stage 9, 9.5: those stages repair it |
| At each publication of the graph the component log reads the flow of every Running component. What that costs in a large graph is not measured | `objects` in `controller/component_log.rs`; it fits task 1 of `briefs/stage-8-large-graphs.md` |
| What a transform of a port costs for each record is not measured: no bench has a case with one | `graph-runner/src/transforms.rs`, `graph-runner/benches/speed` |
| A request with `replace` or `begin_again` and with new settings that the type of the component cannot judge is accepted, and the component begins again. No test shows it | `choices.md`, "The loss of a plan is the greatest of what asks for one" |
| A test pushes orders 5 and 6 as soon as `big-orders` is Stopping, and passes only because nothing comes between that state and the drain | `uf1_a_switch_drains_first` in `lib/tests/management/change_while_data_flows.rs` |
| The test kit: a wait in one task, while another task calls `restart()`, ends with "`disk` has crashed"; a crash later than 20 s into `start()` is noticed only at the limit of the start; `.logged()` with a step of the host that calls `with_plugins` loses the store `disk`; the configuration is kept as an object, so a test does not see a field that is never written to disk | the review of stage 7, step 18: `graph.rs`, `setup.rs`, `stores.rs` in `components/test-graph/src/` |
| `IndexBackendPlugin` with its two implementations: only the stores' own tests use them | `briefs/stage-7-step-20.md` |
