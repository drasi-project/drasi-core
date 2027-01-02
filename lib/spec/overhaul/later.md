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
| A removed component cannot be built any more, because its plugin is gone, for example: its partition stays on disk as long as its erase is open | costs disk space | the review of 8.2-erase: `management/pruning.rs`, about 271 |
| A change waits for the failed clean-up of a component that stays, and an erase is open at that moment: the graph is Changing until a person retries | two things at once | the same |
| An `apply` can be refused with the error of an earlier pass | rare | step 8.2-name, part 2a; `management/runtime/driver.rs` |
| A component gets an absent sender while its `start` takes more than 10 s: it then runs without that sender until the next change | slow starts | the same |
| An error that only says "too early" is lost when a clean-up fails at the same moment, and the change is then an error | two things at once | the review of the same step: `underlying` in `graph/engine/error.rs` |
| While an all-or-nothing change is open, the pause before a new look stays at 100 ms and does not grow | costs a little work | the same step |
| A component that leaves and is already paused refuses a start with "nothing is needed"; it should say that it leaves | short moments | step 107-code |
| A preview of an all-or-nothing snapshot with other IDs does not say that the change would be refused | a snapshot with other IDs | the same |
| What a component keeps outside stays there, when the component left in an earlier program and the configuration has the provider or the store that it used in another form now. The log names it at each start | rare | step 8.2-erase |
| A component that comes back after its clean-up had failed for good answers a retry with an internal error (ran) | rare; part of 8.2-name, part 2a, point 3 | step 8.2-erase |
| A component waits, goes to another store and comes back: its data is emptied, although nobody has touched it | rare, the data is made again | step 6-C1 |
| With a configuration in memory: a component leaves while its store refuses everything, and its ID comes back in a later process with the same settings. It finds its old data | rare | step 6-C1 |
| Garnet: the first opening of a component reads all keys of the server within the 5 s of a build. With many millions of keys a component may never be built | large servers; stage 10 repairs it with the other work on Garnet | the review of step 6-C1 |
| Two programs without an ID of their own on one RocksDB folder: the second opens nothing while the first runs, which is right, and the cause does not say that another process has this instance | a mistake of a host | the same review |
| In a logged graph an update that loses data and is still open at a start keeps the old rows (ran) | only a logged graph; step 16b, part 3 | step 8.2-erase |
| A store that fails is named by each component that waits for it, and not once for the whole graph | only a logged graph | `briefs/stage-7-step-16c-2.md` |
| The first request of an instance without a configuration is a merge with `graph: logged`: it is refused because of a "first configuration" that is not there. After a host's own change as the first request, a logged definition is refused too | rare; only a logged graph | the review of stage 7, step 16c, part 1: `not_as_stored`, `check_context` |
| An all-or-nothing change brings the missing entry of the store `disk` and is put back: the entry goes, although the log may have begun (T4) | rare; only a logged graph | the same: `write_put_back` |
| A newer plugin of `big-orders` has one OUT port more, or lacks one that nobody reads: at the next start its data is erased and it begins again, although no host asked for a loss | after an update of a plugin; only a logged graph | `choices.md`, "A sender whose kind lost the port that a reader reads"; `with_other_ports` in `graph-flow/src/log.rs` |
| A component of a logged graph that had no plan at the start goes on only in the next process: also when a new definition repairs it at once, and when it was removed and is back under its ID. Its cause says so. A reader that was refused for a port of it keeps that cause as long | after an update of a plugin that refuses the stored settings | `Places::holds_places` in `controller/data_flow.rs`; the runner can do it already (`Runner::gets_its_plan`) |
| The plugin of a bootstrap provider is missing at a start: its reader is not built, also when it has loaded long ago (K2 and P4 let it run). Nothing is lost. A memory graph does the same | a plugin that is missing | `without_a_plan` in `controller/data_flow/logged.rs`; the test `lg2_a_reader_of_a_provider_without_a_plan_keeps_its_data` |
| Two plugins at once have a fault that only the runner of a logged graph sees: the whole graph waits and says why. Nothing is lost | rare: two things at once | `makes_the_logged_runner` in the same file |
| A put-back in a logged graph erases rows that should stay | only a logged graph | the plan of 8.2-erase; look at it in stage 7, step 16b, part 3b |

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
