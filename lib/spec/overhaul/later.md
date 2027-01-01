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
| A `settings_changed` that never returns holds a component that works for as long as nobody stops it. At rest it has a limit (ran) | a fault of an author | the same, task 9 |
| A component that failed in an open change stays Failed when an earlier change gives it another sender (ran) | rare | `briefs/plan-8-2-repairs-engine-4b.md`, task 9 |
| The stream of starting data is read after the `dispose` of its object (once in 229 random runs) | rare | the same, task 11 |
| A change back to the settings of a component that failed makes no new object | rare | `briefs/drafts/stage-6-management-repairs.md`, D7 |
| An object that never got its place comes back with the wrong index; an old object can still call the index; a best-effort change of a resource loses an index in memory | rare: a store that does not open | `briefs/plan-8-2-index.md` |
| A put-back in a logged graph erases rows that should stay | only a logged graph | the plan of 8.2-erase; look at it in stage 7, step 16b, part 3b |

## What only we meet

| What | Where it is described |
|---|---|
| Three tests depend on the load of the machine: a limit of 100 ms, a test of speed with 40 components, a count of builds | `briefs/plan-8-2-unsteady-2.md` |
| A graph of 10,000 components costs the runner a hundred times as much as one of 1,000 | `briefs/stage-8-large-graphs.md` |
| Exceptions in the properties of the models that no instance reaches, and random runs of a model that end early | `briefs/model-evidence.md` |
| The random runs do not take a port or a provider away, and do not stop and start the instance | `briefs/plan-8-2-wider.md`, parts 1b and 3. Part 2 (all-or-nothing) goes into the one step of random runs at stage 8 |
| Four places of the controller that publish a failure at rest and that no host reaches, and the guard for them | `briefs/plan-8-2-repairs-engine-4b.md`, tasks 3 to 6 |
| `ask` in `sqlite-common` and `request` in the Host SDK can wait for an answer that never comes | `plan.md`, stage 9, 9.5: those stages repair it |
