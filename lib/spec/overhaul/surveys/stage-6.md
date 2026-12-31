# Stage 6: DrasiLib as a unit. What is there, what is missing, and the steps

Read-only survey, 2026-12-30, of the frozen tree `trees/base-m21/drasi-core`. Nothing was built, tested or model-checked for it. "Rule 54" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "H4" is a rule in the header of `unit_change.qnt`. "The page" is `lib/spec/overhaul/call-sites.md`. "Removal step 27" is a step of section 4.2 of `surveys/old-path-removal.md`. All-or-nothing is written AoN in tables.

Choice 50 is not in the frozen tree (its `choices.md` ends at 49). I read it in the main checkout.

Short names for paths:

| Short | Path |
|---|---|
| `mgmt/` | `lib/src/management/` |
| `rt/` | `lib/src/management/runtime/` |
| `ctl/` | `lib/src/graph/engine/controller/` |
| `rec/` | `lib/src/graph/engine/controller/reconcile/` |

## 1. The answer in short

- There are 14 steps. **Step 1 (the records of a change) is first.** Every later part needs its form, and it writes no file that removal steps 20 to 27 write.
- The core of the stage is the node with two objects (steps 5 and 6). It is work in `ctl/`, where one writer works at a time. It waits for removal step 29.
- Three facts of today decide the size of the work:
  1. The graph disposes the old object **before** it builds the new one (`rec/execute.rs`, `execute_reserved`).
  2. The task that owns the configuration serves no other request while it carries out a change (`rt/driver.rs`, `run`). A `withdraw`, a refusal "change in progress" and a time limit cannot reach it.
  3. The store of a component is opened when its object is built (`component_type.rs`, `create`). A staged object must not open it (rule 40).
- Three call sites of the page cannot be built as written today: `change.revision` (a method today, a field on the page), `Entry::object` for a kind with settings that have no default, and an object of the program in the builder of an instance that keeps its configuration. See 2.3, 2.1 and section 5.

## 2. What each part needs

### 2.1 U5: best effort or all-or-nothing

**The rule.** Each request says which of the two it is (18). Best effort carries out each component on its own and puts nothing back (19). An all-or-nothing change is prepared apart from the running graph, then applied. When a part fails, the previous configuration goes back as a new revision with its own journal entry, which says what it reverses (20 to 23, 55, 58). Removals are last and are never put back (34). Every such change has a time limit and can be withdrawn (52). While it is open every other definition is refused (53). A new process puts back an unfinished one, or finishes it when its removals had begun (56).

**Today.**

| Part | Where | What it is |
|---|---|---|
| The two ways | nothing | The text of `mgmt/request.rs` says that every change is best effort. |
| The journal entry | `components/contracts/src/configuration_change.rs`, `ConfigurationChange` | It has no mode and no "reverses". |
| The stored configuration | `mgmt/store.rs`, `CommittedConfiguration`; `mgmt/journal.rs`, `StoredConfiguration` | No open change, no previous configuration. |
| One place where a request is accepted | `rt/driver.rs`, `commit_prepared` | **A good base.** Receipts, "accepted once" and "no change, no revision" are right. |
| Going back | `ConfigurationOperation::inverse` in the contracts; `mgmt/change.rs`, `apply_change` | **A good base.** The inverse of an entry, laid over the current configuration, is the previous one. |
| Carrying out | `rt/driver.rs`, `realize`, then `rec/execute.rs` | One pass for everything: stop and dispose, commit, build, start. |
| Serving requests | `rt/driver.rs`, `run` | One loop. It awaits `reconcile` inside a command. |
| How a change ended | `lib_core/api.rs`, `settled`; `status.rs`, `ChangeEnd` | `Applied` and `Replaced { by }`. No `PutBack`. |

Not to be kept:

- `UpdateBoundary` and the stored modes `InPlace`, `Restart`, `Recreate` (`update_plan.rs`). The contract has three answers: nothing is lost, the object, the data (`contract::Loss`).
- A retained update: an update that a stopped component holds until its next start (`held_updates` in `rt/update_planning.rs`, `pending_update` and `applied_update` of `Instance`). With a staged object, a stopped component is switched at once.
- `Directive::Restart`. The page has no such word.
- The update planner that asks the live object (`LiveAnswer`). It goes with removal step 29.

**The gap.**

- Build: the mode, "reverses", the open change and the previous configuration in the stored form.
- Build: the phases of an open change (prepare, ask, apply, end), the put-back, the time limit, the withdrawal.
- Build: the notice "this component failed after it got the new settings" from the graph to the driver, and "it was Failed before" so that such a component is not counted (H4, `failedBefore`).
- Build: a node for an added component that is Pending with the reason "waits for its change" (57, H6). `DependencyWait` has no such reason.
- Build: put back, or finish, at open (56).
- Change: the loop of the driver, so that it serves requests during a change.
- Change: the removals of an open change go to the graph as a second change, after the first has ended (34). `commit_desired` in `rec/commit.rs` removes nodes in the same commit today.
- Change: retention. `StoredConfiguration::retain` keeps an entry while an update of it is incomplete. The entry of an open change must stay too.

**The call site.**

```rust
let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;
match core.settled(change.revision).await?.ended {
    ChangeEnd::Applied => ..,
    ChangeEnd::PutBack { revision, reason } => ..,
    ChangeEnd::Replaced { by } => ..,
}
core.withdraw(change.revision).await?;                 // the revision that did it
```

- **Not buildable as written:** `ApplyOutcome` has a method `revision()` and no field. It needs a public field `revision`. The page does not print `reason` as anything but `{reason}`, so `PutBackReason` needs `Display`.
- `.best_effort()`, `.all_or_nothing(limit)`, `.all_or_nothing_default()`, `withdraw`, `ChangeInProgress { open }` and `NoOpenChange` are on the page and nowhere in the code.
- The default limit is on the page: `instance: { changeTimeLimitMs: 60000 }`. `InstanceSettings` has neither this key nor `retryLimit`.
- `settled` answers only for the latest state. For a put-back it must find in the journal that the entry of `revision` was reversed, and by which. It also needs the reason. The page gives four: `Failed`, `TimeLimit`, `Withdrawn`, `NewInstance`. The journal has no place for a reason, and the model's entry has none either. I propose no answer here (section 5, point 9).

**Tests** (public API, scripted components). The last column is the property or the witness of the model.

| Test | Says | Follows |
|---|---|---|
| `u5_an_applied_change_ends_as_applied` | All three components get new settings; `settled` says `Applied`. | `anAppliedChangeIsWhole` |
| `u5_a_build_that_fails_puts_the_change_back` | `big-orders` cannot be built. `email` never stopped. One new revision. | `putBackRestoresTheConfiguration`, `NoPutBackForABuild` |
| `u5_a_component_that_refuses_puts_the_change_back` | `loses` of `email` is an error during the change. | `NoPutBackForAnAnswer` |
| `u5_a_start_that_fails_puts_the_change_back` | The new `email` fails to start. Its old object runs again. | `aFailureWithTheNewSettingsPutsTheChangeBack` |
| `u5_the_put_back_has_a_journal_entry_that_reverses` | Two entries; the second names the first. | `journalMatchesTheRevisions` |
| `u5_nothing_reaches_the_graph_while_a_change_is_prepared` | The build of `email` is held at a gate; no hook of an old object is called. | `nothingIsAppliedWhilePreparing` |
| `u5_an_unbuilt_component_gets_its_old_settings_meanwhile` | `big-orders` waits for `disk`; the part comes while the change is prepared. | `noObjectHasTheSettingsOfAChangeThatIsPrepared` |
| `u5_another_definition_is_refused_while_a_change_is_open` | `ChangeInProgress` names the open revision. Start and stop are still taken. | `NoRefusedWhileOpen` |
| `u5_a_withdrawal_puts_the_change_back` | Also: a second withdrawal is `NoOpenChange`. | `aWithdrawalPutsTheChangeBack` |
| `u5_the_time_limit_puts_the_change_back` | The new settings name a store that is absent. | `NoPutBackAtTheLimit` |
| `u5_the_default_limit_is_the_one_of_the_instance` | `changeTimeLimitMs` with `.all_or_nothing_default()`. | `everyOpenChangeHasATimeLimit` |
| `u5_a_component_that_failed_before_does_not_fail_the_change` | `audit` is Failed and stays so; the change is applied. | `anEarlierFailureDoesNotFailTheChange` |
| `u5_an_old_object_that_cannot_stop_fails_the_change` | `stop` of the old `email` keeps failing. | rule 55, last sentence |
| `u5_a_removal_is_last` | `dispose` with erase of `audit` comes after the start of the new `email`. | `removalsAreLast` |
| `u5_a_put_back_erases_nothing` | A change that removes `audit` is put back; `audit` never stopped. | `putBackErasesNoData` |
| `u5_an_added_component_waits_for_its_change` | `audit` is Pending with its reason; after a put-back it is gone. | `aNewNodeWaitsForItsChange` |
| `u5_an_added_component_without_its_producer_is_applied` | It is Blocked, and the change has ended as applied. | rule 59 |
| `u5_a_new_instance_puts_an_open_change_back` | Persistent store; the first program ends in the middle. | `newInstanceStartsFromItsConfiguration` |
| `u5_a_new_instance_finishes_the_removals` | The first program ends after the removals began. | rule 56 |
| `u5_best_effort_puts_nothing_back` | The same failure, no word: one revision, the cause is in the list. | `onlyAllOrNothingIsPutBack` |

### 2.2 U6: the active and the staged object

**The rule.** A node can hold two objects of one component. The staged one is built and configured, is not started, has no connection and does not open the data (35, 36, 40). The switch stops the active object, puts the staged one in its place and starts it (37). The host sees one component with one state (38, 39). This is used for every update that needs a new object, in best effort too (43). In best effort the old object is disposed after the switch succeeds (42). In an open change it is kept, a damaged one too, and a put-back switches back to it (54, 60). When a best-effort build fails, the old object goes on with its old settings, and the list of what needs fixing says so (50).

**Today.**

- `ctl/instance.rs`: `InstanceSlot` has one value, an `Instance` with one object. There is no place for a second.
- `rec/execute.rs`, `execute_reserved`: pause, stop and dispose what is replaced, release resources, commit, build, start. So a failed build leaves no object.
- `ctl/launch.rs`: `Operation::Create` builds the object into the lease of the active one.
- `component_type.rs`, `create`: opens the store of the component, then builds. The graph's side that the object gets belongs to the component, not to one object (`Owner::Component` in `graph-runner/src/world.rs`).
- `status.rs`, `Problem`: has no word for "runs with its old settings".

What can be the base:

- **The runner already has the exchange.** `Runner::built`, called while the component has an object, is the exchange of the two, with `keeps_data` for the answer. The old one cannot run any more. The object that comes back from a switch back can be given to `built` again (`BuiltObject::into_object`). DrasiLib does not use this order today: it disposes first and notes the number in `Mailbox::kept`.
- `HeldObject` in `ctl/data_flow.rs` already says where one object is. A staged object is a `HeldObject::New` that waits.
- `ComponentStore` (`component_stores.rs`) is a handle that the graph opens and closes. An object can have it before it is open.
- `stop_instance` and `stop_again` in `rec/waits.rs`: the stop with its own retries is what the switch needs.

Not to be kept: the replacement as "retire, then a new generation of the slot" (`replacement`, `retired_instances`, `prepared.components` for a component that stays), and `Mailbox::kept` when nothing disposes first any more.

**The gap.**

- Build: a second place in the slot, with its settings and whether it is damaged.
- Build: an operation that builds beside a running component. It publishes no state (39), so it cannot be today's `Create`, which publishes Creating.
- Build: the switch as one operation of the controller. After `stop` returns, the exchange follows at once, and the old object is not started in between (H2).
- Build: the disposal of the object that waits: after the start of the new one, or when the component is at rest and the graph will not start it (H3).
- Build: the state change "Stopped or Blocked to Failed" for a damaged object that comes back (H3). `component_state.qnt` does not have it, and `unit_change.qnt` does. `conformance.py` judges the record of the tests, so it must learn this one addition, and never through `lifecycle_differences.tsv`.
- Change: open the store at the switch, not at the build. The old object's store closes first.
- Change: the order of `execute_reserved`: build beside, then stop, exchange, start.
- Change: an update whose store itself is replaced. The old object must leave before the old store does (P6).

**The call site.** None: no method names a staged object. A host sees it in three places: a component stays Running during a build, `needs_fixing` has a new problem, and `.replace(name)` works without a gap. The page has no name for the new problem.

**Tests.**

| Test | Says | Follows |
|---|---|---|
| `u6_the_old_object_runs_until_the_new_one_is_built` | The build of the new `big-orders` is at a gate; records still arrive at `email`. | `NoSwitch` |
| `u6_the_switch_stops_the_old_object_and_starts_the_new_one` | The order of hooks: build, stop, start, dispose of the old one. | `stateIsOfTheActiveObject` |
| `u6_a_build_that_fails_leaves_the_old_object_running` | Best effort: Running, in the list, configuration accepted. | `oldObjectStaysWhenNewCannotBeBuilt` |
| `u6_a_retry_builds_the_new_object_again` | `retry_component` clears the entry of the list. | `requestRetry` |
| `u6_a_staged_object_does_not_open_the_store` | A test store counts what is open: never two for `big-orders`. | rule 40 |
| `u6_an_open_change_keeps_the_old_object` | No `dispose` before the end; after a put-back the same object number starts again. | `theReplacedObjectIsKeptWhileTheChangeIsOpen` |
| `u6_a_damaged_object_comes_back_failed` | It is never started; a start request builds a new one. | `aDamagedObjectThatComesBackIsNeverStarted` |
| `u6_a_damaged_object_is_disposed_at_once_in_best_effort` | Nothing waits in the second place. | `onlyAStagedObjectIsKeptDamaged` |
| `u6_a_stopped_component_is_switched_and_stays_stopped` | No start, and the old object is disposed. | H3 |
| `u6_a_shutdown_disposes_both_objects` | Shutdown while a build is at a gate, and after a switch. | `shutdownLeavesNothingStaged` |
| `u6_an_export_has_no_staged_object` | `export_definition` and the store during a build. | rule 51 |

### 2.3 U7: objects that the program supplies

**The rule.** A program can hand over an object that it built, through the same request path (30). It is configured and not started; from then on the graph runs its life (44). DrasiLib cannot build it again. So an instance that holds one does not keep its configuration (45). An instance that keeps its configuration on disk accepts it and stops keeping from there on (47). The store has the configuration from just before (48). Keeping never starts again in that instance, later entries and snapshots are in memory only, and the host can read which revision is the last on disk (49).

**Today.**

- `ChangeRequest::provide(ComponentBatch)` in `mgmt/request.rs`: a request form of its own, with a topology and bindings. It takes no definition, no directive and no preview. **Not to be kept** (choice 24 of the page: no second request form).
- `rt/prepare.rs`, `prepare_bound_batch`: refuses it when the store requires definitions that can be built again. It keeps the batch in `pending_bindings`.
- `ComponentConstruction::External { binding }`: a component in the topology without a recipe. It is the only place where "supplied" is stored.
- `lib_core/api.rs`, `carry_out`: an entry can carry a function of the program beside it (`IntoEntry`, `give` and `take_back` in `application.rs`). **This is the base:** an object is code beside an entry in the same way, given once.
- `ConstructedComponent::of_contract` takes a `ComponentObject`. So an object of the contract can enter the graph.
- `status::Persistence` has `Kept` and `Memory`, and no `Ended`.
- `mgmt/pruning.rs`: at every start the data of owners that the configuration does not have is erased. **This gives the last sentence of rule 49** as long as the owner record is still written after the keeping has ended.
- `without_removals` in `rt/apply.rs` refuses the removal of a producer when its reader is a supplied object, because that reader "cannot wait". That is against "a removal is never refused" (T3).

**The gap.**

- Build: `Entry::object` and `ObjectEntry` with `.input`, `.state_store` and `.bootstrap`; the word `.ending_persistence()`; `WouldEndPersistence`; `HoldsSuppliedObject`; `Persistence::Ended { last_on_disk }`.
- Build: a session that goes on in memory. From the request that brings the object, `commit`, `snapshot`, `complete_updates` and the journal are in memory, with the older entries still readable. `MemoryConfigStore` in `mgmt/memory.rs` is the base.
- Change: a supplied component keeps its inputs as written, so that it can wait like every other.
- Remove: `provide`, `ComponentBatch`, `TopologyBindings` for components, `pending_bindings`, `AuthoringOperation::Provided`, and the checks of an external binding in `rt/driver.rs`.

**The call site.**

```rust
let email = Entry::object(Email::new(client)).input("big-orders").bootstrap(Bootstrap::None);
core.add_reaction("email", email).ending_persistence().await?;
```

- **Not buildable as written for every kind.** `Component::ports` needs the settings of the component. `Entry::object(object)` gives the object and no settings. DrasiLib can ask with empty settings, which works only when each setting has a default. For a kind whose ports or needs depend on its settings, the answer would be a guess. The page has no way to give them.
- `Entry` and `ObjectEntry` live in `drasi-contracts` (`definition/written.rs`). `Entry` is a value that is cloned and written as text; an object is neither. So `ObjectEntry` is a type of its own, as on the page.
- The page: a logged graph refuses an object (stage 7), and without the word a keeping instance refuses the request. The rules page says only "accepts". The two agree: the word is the "yes" of the host.

**Tests.** The deleted tests that name stage 6 (6.3) in `deleted-tests.tsv` are in the last column where one comes back.

| Test | Says | Follows |
|---|---|---|
| `u7_a_supplied_object_runs_like_any_other` | `email` is initialized, started, gets a row, is stopped and disposed once. | rule 44 |
| `u7_a_keeping_instance_refuses_it_without_the_word` | `WouldEndPersistence`; nothing is stored; the object is disposed or never touched (point 6 of section 5). | the page |
| `u7_keeping_ends_at_the_object` | `status().persistence` is `Ended` with the revision before. | `keepingEndsAtTheFirstSuppliedObject` |
| `u7_a_new_instance_starts_from_the_revision_before` | Two later definitions are gone too. | `storeKeepsThePointBefore` |
| `u7_keeping_does_not_begin_again` | `email` is removed, and `Ended` stays. | rule 49 |
| `u7_a_snapshot_is_refused_while_an_object_is_held` | `HoldsSuppliedObject`, also for the export; both are possible after the removal. | `noSnapshotWithASuppliedObject`; `a_merge_into_an_instance_that_cannot_be_exported` |
| `u7_a_definition_of_others_is_still_taken` | A merge that changes `audit` works beside the supplied `email`. | rule 47 |
| `u7_a_failed_object_is_not_built_again` | A failed `initialize`: start and retry are refused, and the list names the removal. | `aSuppliedObjectIsNotBuiltAgain` |
| `u7_data_of_a_component_that_was_not_kept_is_erased` | `audit`, added later, has data in `disk`; the next instance erases it. | `dataOnlyOfComponents` |
| `u7_a_reader_that_is_supplied_waits_for_its_producer` | `big-orders` is removed; `email` is Blocked and starts when it is back. | P5, T3 |
| `u7_a_refused_request_releases_its_object` | An object under a taken name. | `a_rejected_registration_releases_its_resources…` |

### 2.4 UF1 to UF5: a change of a host while data flows

**The rule.** The flow follows the states of the components (UF1). At a switch a component keeps its data or begins again, as it answered before, and a switch back follows the same answer (UF2, rule 61). A staged object takes no part in the flow (UF3). An update on the same object changes nothing in the flow (UF4). A component that lost its place while it was stopped for a switch is Failed; a new object that keeps the data keeps the error (UF5).

**Today.** The header of `unit_flow.qnt` says that no code follows `mcg.qnt`. That is no longer true: the runner does, through `ctl/data_flow.rs`.

- UF1: `follow_graph` and `Wired`. In place.
- UF2: the answer comes from `ComponentFactory::loss_of` and `plan_by_loss`. The runner exchanges with `keeps_data`. The test `g6_uf2_…` in `graph-runner/tests/runner/object.rs` covers the runner. There is no switch back anywhere.
- UF3: nothing, because there is no staged object.
- UF4: `Runner::settings_changed`, and `give_settings` in `rec/realize.rs`. In place; the runner has a test `s5_c6_uf4_…`.
- UF5: `follow` in `graph-flow/src/graph_flow.rs` clears the mark "failed for its error" when the object is exchanged, also when the data is kept. The error of the place itself stays. So the graph fails the new object for the same error again. The model does the same (its step after an exchange takes the component out of `errors`, and the graph fails it once more). I found no test that says it.

**The gap.** Build: a test of the switch back in the runner. Change: the switch of step 6 calls `built` as an exchange, before the old object is disposed. The answer is stored with the change, because a put-back asks nobody again. Connections: the runner refuses to change a connection of a reader whose object has run (`Runner::connect`, `disconnect`). So an exchange that comes with other inputs is "object gone, connections, new object that begins again", and the put-back of it is the same in the other direction. The kept object can come back so, because its answer was "the data".

**The call site.** The same as in 2.1.

**Tests**, in a file of their own, each with orders that flow during the change:

| Test | Says | Follows |
|---|---|---|
| `uf1_a_switch_drains_first` | The old `big-orders` processes what it had, then the new one starts. | `stopReturnsOnlyAfterTheDrain` |
| `uf2_a_component_that_keeps_its_data_goes_on` | `email` gets each order once, and the numbers go on. | `aComponentThatKeepsItsDataGoesOn` |
| `uf2_a_component_that_loses_its_data_begins_again` | `big-orders` loads again, and so does `email`. | `aNewObjectBeginsAgain` |
| `uf2_a_switch_back_goes_on_where_the_new_object_stopped` | Kept data: no order twice, none lost. | `NoComponentKeepsItsDataAtASwitchBack` |
| `uf2_a_switch_back_after_lost_data_begins_again` | Settings back, data loaded again. | `NoReaderBeginsAgainBehindASwitch` |
| `uf3_a_staged_object_gets_no_record` | Its build is done and the switch is held: it has no step. | rule UF3 |
| `uf4_an_update_on_the_same_object_keeps_the_flow` | Live setting during a stream of orders; no stop. | `NoUpdateOnTheSameObjectKeepsTheFlow` |
| `uf5_a_place_lost_during_a_switch_puts_the_change_back` | A small buffer; `email` is Failed with its old object too. | `noComponentThatKeptItsDataFailsForItsError` |

### 2.5 The other differences of the headers

| Difference | Today | What is to do |
|---|---|---|
| A later definition replaces the plan of an earlier one (`drasilib_unit.qnt`; plan 6.4) | **Refused in three places:** `refused_updates` in `rt/apply.rs`, `plan_updates` in `rt/update_planning.rs`, `new_updates` in `mgmt/journal.rs`. The contract of `ConfigurationSession::commit` promises the refusal too. | Take out all three. A commit marks the earlier operation of the component as closed. Test: `u4_a_later_definition_replaces_a_plan_that_is_not_complete`. |
| "A snapshot is not exported as a definition" | **Not true any more.** `export_snapshot` is in `lib_core/api.rs`, with `export_desired`. | Correct the header, with the owner's yes. |
| An update that a stopped component retains (header of `unit_change.qnt`) | `held_updates`, `rebuild_stopped_updates`, `waiting_restarts` | Goes with the switch of a stopped component (H2). |
| "No code follows `mcg.qnt`" (`unit_flow.qnt`) | Not true any more | Correct the header, with the owner's yes. |
| `.replace(name)` and `.begin_again(name)` (page, 3.2) | `Directive::Replace` exists; "begin again" exists nowhere in `lib/src` | Two words and one plan: a new object that keeps, or that loses, the data. The replacement keeps the data without a question to the component. |
| `preview.loses` (page, 3.1) | `Preview` has `change`, `findings` and `normal_form`. The preview computes the same plans as the commit (`rt/apply.rs`, `preview`). | Read `PlannedLoss` from the plan. |

### 2.6 Choice 50: an open moves no revision

**The rule.** A new instance has the stored revision, or one more when it put a change back (U1). Only an accepted definition or a put-back moves the revision (U2). So the matched form of a component whose plugin is back is used, and stored with the next accepted definition or in place.

**Today.** `reconcile_active` in `rt/driver.rs` commits twice at an open: the normal form of the stored configuration, and the result of `match_with_plugins`. Each takes a new request ID, a new revision and a journal entry.

A third place does the same at a **start**, not at an open: `resolve_for_start` commits new values of references to the environment or to parameters. Choice 50 does not name it (section 5, point 4).

**The gap.** Hold the form that is used beside the stored one. The next accepted definition is computed from the form that is used, and its entry must still lead from the stored form to the new one (`apply_change(a, diff(a, b)) == b`). So the diff starts at the stored form, and "no change" is judged against the form that is used.

**Tests:** `u1_an_open_moves_no_revision` (stored form that is not normal), `u1_a_plugin_that_is_back_moves_no_revision`, `u2_the_next_definition_stores_the_matched_form`, `u2_the_same_definition_after_an_open_is_no_change`. The base is the store of a program in `lib/tests/reconciliation/deferred_dependencies.rs`: it says that it is persistent and stays when the instance closes.

## 3. The steps

Sizes: changed lines of `src`, then tests. Each step is meant for one engineer, two to four hours. The sizes are estimates from the length of the functions named above.

| # | Step | What it does | Files it writes | Size | Needs | Beside |
|---|---|---|---|---|---|---|
| 1 | Records of a change | Mode, `reverses`, the open change and the previous configuration in the stored form; an open entry is never dropped; the session can end an open change. No behavior yet: every request writes "best effort". | `components/contracts/src/configuration_change.rs` and its folder; `mgmt/{journal, store, memory}.rs`, `mgmt/journal/`; the stores of the tests | 450, 10 | | 2, 3 (see note a) |
| 2 | The switch back in the runner | An object that was exchanged comes back with `built`, with and without the data; UF5 with a kept error. Mostly tests. | `graph-runner/src/{runner, world, object}.rs`, `graph-runner/tests/runner/object.rs`, `graph-flow/src/graph_flow.rs` | 150, 8 | | all but 5, 6 |
| 3 | An open moves no revision | 2.6. | `rt/{driver, definitions}.rs`, `mgmt/seed.rs`; a test file `management/opens.rs` | 250, 4 | removal 28 | 1, 2 |
| 4 | One plan for a change | The answer `Loss` is the plan. A later definition replaces the plan of an earlier one. The retained update goes from the planning. | `rt/{update_planning, apply}.rs`, `engine/update_plan.rs`, `mgmt/updates.rs`, `mgmt/journal.rs` | 600, 8 | 1, removal 29 | 2, 5, 7 |
| 5 | Build beside the running object | The second place in the slot; the build that publishes no state; the store opens at the switch; a failed build in best effort leaves the old object. | `ctl/{instance, launch, completion, data_flow}.rs`, `component_type.rs`, `component_stores.rs` | 700, 6 | removal 29 and 30; 2 | 4, 7 |
| 6 | The switch | Stop, exchange, start as one operation, for a running and for a stopped component; the disposal of the object that waits; the new order; the new problem in the list. | `rec/*`, `ctl/{states, retire, shutdown, data_flow, start, stop}.rs`, `status.rs`, `lib_core/api/state.rs` | 800, 9 | 4, 5 | 7 |
| 7 | The driver serves requests during a change | The carrying out becomes a future that the loop polls beside its commands, with a timer. Still best effort only. | `rt/{driver, handle}.rs`, `mgmt/runtime.rs` | 450, 5 | 3 | 4, 5, 6 |
| 8 | An open change in the graph | The controller keeps replaced objects while a change is open; "waits for its change"; what failed before; the notice of a failure; end and switch back; damaged objects. | `ctl/{command, event_loop, graph_control, completion, instance}.rs`, `rec/*`, `component/lifecycle/model.rs`, `conformance.py` | 800, 8 | 6 | 13 |
| 9 | An open change in the driver | Prepare, ask, apply, end; put-back as a revision; removals last; time limit; withdrawal; a new process. | `rt/open_change.rs` (new), `rt/{driver, prepare, handle}.rs`, `mgmt/apply.rs` | 700, 6 | 1, 7, 8 | 13, when it is late |
| 10 | The words of the host | `best_effort`, `all_or_nothing`, `all_or_nothing_default`, `withdraw`, the field `revision`, `PutBack`, the two errors, `changeTimeLimitMs`, `retryLimit`. The `u5_…` tests through the API. | `mgmt/request.rs`, `lib_core/api.rs`, `error.rs`, `status.rs`, `definition/entries.rs` of the contracts, `definition/settings.rs`; `tests/management/unit_change.rs` (new) | 400, 20 | 9, 13 | none |
| 11 | An object of the program | `Entry::object`, one request path; `provide` and the batch go. | `definition/written.rs` of the contracts, `builder/query.rs`, `mgmt/{request, authoring}.rs`, `lib_core/api.rs`, `rt/{prepare, apply, driver}.rs`, `graph/instance/{components, creation}.rs`; `tests/management/supplied.rs` (new) | 700, 7 | 6, 10 | 12 |
| 12 | A change while data flows | The tests of 2.4, and the repairs they ask for. | `tests/management/change_while_data_flows.rs` (new); repairs in `ctl/data_flow.rs` | 100, 8 | 10 | 11 |
| 13 | `replace`, `begin_again`, `preview.loses` | The two words, and the loss in the preview. `Directive::Restart` and `.directive(..)` go. | `mgmt/request.rs`, `rt/{apply, update_planning}.rs`, `Directive` in the contracts | 350, 6 | 4, 6 | 8, 9 (note b) |
| 14 | The keeping ends (14a), replay and headers (14b) | 14a: the session that goes on in memory, `Ended`, the refusals of snapshot and export. 14b: replay of `drasilib_unit.qnt`, the headers, the gate. | 14a: `mgmt/{memory, store, pruning}.rs`, `rt/handle.rs`, `status.rs`, `lib_core/api.rs`. 14b: tests, `lib/spec/*.qnt` headers (owner's yes) | 400, 6 and the replay | 14a: 11. 14b: all | 14a: 12 |

Notes:

- (a) Steps 1 and 3 share no file. Step 3 calls `commit` as it is.
- (b) Step 13 writes `rt/apply.rs`. Step 9 writes `mgmt/apply.rs`. They do not meet. Step 13 and step 10 meet in `mgmt/request.rs`, so 13 ends first.
- Steps 10, 11 and 14a each write `lib_core/api.rs`, so they run in sequence.
- Steps 5, 6 and 8 are one writer in `ctl/`, in sequence. Step 5 writes `data_flow.rs` and so does step 6.

**Which is first, and why.** Step 1. It has the form that steps 4, 9 and 14 store and read. It has no behavior, so it cannot be thrown away by the removal. Step 2 can start at the same moment.

**Rounds.**

| Round | Steps | While the removal does |
|---|---|---|
| A | 1, 2 | 20 to 27 |
| B | 3 | after 28, beside 21 to 27 |
| C | 4, 5, 7 | nothing: after 29 and 30 |
| D | 6 | |
| E | 8, 13 | |
| F | 9, then 10 | |
| G | 11, 12 | |
| H | 14a, 14b | |

The longest chain is 4 or 5, 6, 8, 9, 10, 11, 14a, 14b: about 24 hours at three hours each, after the removal has ended.

**Each step and the removal steps 20 to 30.** Steps 11 to 19 of the removal are done.

| Step | Must be before it | Can run beside it | Should wait for, to avoid throw-away work |
|---|---|---|---|
| 1 | none | 20 to 26, 28 | 27 writes the record of a connection in the same contracts file if the pipe has a record there. One of the two takes that file at a time. |
| 2 | none | all | none: the removal does not touch the runner |
| 3 | 28 (choice 50 says so: the same files) | 21 to 27 | 29 writes the factories in `rt/driver.rs`, so step 3 ends before 29 begins |
| 4 | 28, 29 | 30 with care for `allow` lines | 29 takes away the old planner. Before it, this step would change code that goes. |
| 5 | 20 (one variant of `NodeObject`), 21 to 25, 27, 29 | none in `ctl/` | the same. Step 20 alone would allow a start, but 21, 24, 25 and 27 then cut the same functions of `launch.rs` and `commit.rs`. |
| 6 | as 5 | none | as 5 |
| 7 | 28, and step 3 | 21 to 27 | 29, for `effective_factories` |
| 8, 9 | as 5 | none | as 5 |
| 10 | none by itself | 30 meets it in the re-exports of `lib.rs` | 30 |
| 11 | 27 (`TopologyBindings` and external pipes), 29 | none | 29 |
| 12, 14 | all | none | all |
| 13 | 29 | none | 29 |

If the removal is late, steps 1 and 2 need nothing of it, and steps 3 and 7 need only its step 28. Step 7 then has to keep `effective_factories` as it is, because removal step 29 changes it later.

## 4. The largest risks

1. **The driver loop (step 7).** Everything in `rt/` assumes that nothing else happens while a change is carried out: `pending_deprovision`, `finish_directives`, `finish_ready_updates` and the confirmation of an update are written for that. When the loop serves requests in between, each of these can meet another command. This step is best done with behavior unchanged and all tests green before step 9.
2. **`ctl/` has one writer, and the removal is there until step 29.** Steps 5, 6, 8 are the longest part of the stage and cannot be split between engineers.
3. **The order in `rec/execute.rs` (step 6).** Stop, release of resources, commit, build and start are woven together, with an answer for each failure in between. The tests of `test_support::reconciliation` check the old order as rules. `resource cleanup before build` and `build before stop` cannot both hold when a store is replaced in the same change.
4. **The store of a component (step 5).** An object gets its index handle at `build`. If any object reads its index in `build` or `initialize`, it fails when the store opens later. The contract says of `build` that it opens nothing. It says nothing about `initialize`.
5. **An open change in the store (steps 1, 9).** The redb store implements the same trait and is out of the build until stage 10. Its form changes unseen.

## 5. What the models do not decide

1. **Is `initialize` called on a staged object before the switch?** The models have no step of this name for a staged object. `drasilib_unit.qnt` says of the first object that it is "built and initialized" in one step, and at a switch there is no state Creating (H2). From these two it follows: yes, a staged object is initialized before the switch, and an `initialize` that fails is a build that fails. The rules page says "built and configured".
2. **`.replace` and `.begin_again` in an all-or-nothing change.** `drasilib_unit.qnt` leaves directives out. For `replace` the answer follows from rule 54: it is a change that needs a new object, and a put-back brings the old one back. For `begin_again`: rule 61 says that the answer about the data holds for the put-back too, so the component begins again a second time. Rule 21 says that data is not promised. Whether a request that has only a `replace`, and changes no settings, gets a revision is not in the models. Today it gets one.
3. **A change of a supplied component, other than its removal, and adding a component again while its removal is not complete.** Both are left out of `drasilib_unit.qnt` by its header. No answer in the models. Today the first is refused ("external objects require explicit removal and addition").
4. **New values of references at a start.** `resolve_for_start` accepts a configuration with a new revision, with no request of a host. U2 says that only an accepted definition or a put-back moves the revision. By that rule it must not. Choice 50 decides this for an open and does not name a start. The values are in the journal today, so taking them out changes what a journal reader sees.
5. **Resources in an all-or-nothing change.** A change can replace the store `disk` and its users together. The unit models have one absent or present part and no replaced one. P6 says that a component without its store is disposed. Rule 54 says that the replaced object is kept. For a user of a replaced store the two meet, and there is no answer in the models. Choice 50 and the present code refuse a change of state of a store that a built component uses, so the case is left only for a store that is removed or a provider.
6. **A supplied object whose request is refused, or whose change is put back.** The models say that the component is gone after a put-back. They do not say whether the graph calls `dispose` on an object that it never initialized. The deleted tests said that a refused object is released. No answer in the models.
7. **A supplied object at the builder of an instance that keeps its configuration.** `with_reaction("email", Entry::object(..))` has no place for `.ending_persistence()`. The page shows the word on a request only. No answer in the models or on the page.
8. **What a host reads as the kind of a supplied object.** Choice 47 leaves it to this stage. The object is of a type with a kind (`Component::KIND`), so `Entry::object` can give it. The models have no kind.
9. **Where the reason of a put-back is kept.** The page gives `PutBack { revision, reason }`. The entry of the model has the mode and what it reverses, and no reason. After a restart, `settled` could say `NewInstance` from the journal only if the reason is in it. No answer in the models. A field beside `reverses` contradicts nothing in them.
10. **Host-owned components in an all-or-nothing change, and an open change of the author when a host sends its own.** `drasilib_unit.qnt` leaves owners out. Rule 53 says "every other definition". A change of a host is a definition on the page, so it is refused while a change is open.
11. **Isolation groups.** Left out of the models. An all-or-nothing change over two processes has no answer. Question 4 of the page (do the groups stay?) is open.
12. **The components that a change reaches and does not name** (rule 14). When `big-orders` begins again, `email` begins again too. Nothing gives `email` a new object for it, so there is nothing to put back at `email`. Its flow follows UF2. The models have only the components with other settings in the change. Today's cascade (`cascade_rebuilds`) gives such readers new objects; B7 does not need that.
13. **A definition that gives an entry another kind under the same name.** In an open change the old component is removed last and the new one is added first, so one name has two nodes for a time. The models have one node for each name and no kind. No answer in the models. I did not find in the code how such an entry is treated today.
14. **What the switch does in a logged graph.** `spec/README.md` says that no model covers a change of a host while data flows in a graph that logs its data. Stage 7 meets this.

## 6. What I could not confirm

- **Sizes and hours are estimates.** Nothing was built.
- **That the exchange in the runner is enough for a switch back.** I read `Runner::built` and `World::built`, and they allow it. I found tests for an exchange and none for the way back. Step 2 answers this.
- **That UF5 holds with a kept object in the running code.** The lines in `graph_flow.rs` and in the model agree. No run shows it.
- **Which files removal steps 21 to 29 will leave.** The rows of section 3 use the plan of the removal, not its result.
- **Whether removal step 27 writes `configuration_change.rs`.** The file has a field `pipe_requirements` with `PipeCapability`, so it is likely.
- **`rec/preview.rs` and `definition/compile/` were read only in part.** The preview of the controller (1,527 lines) decides what is replaced, and step 6 must change it.
- **The redb configuration store** was not read.
- **Who else uses `provide` or `ComponentBatch`.** A search finds them in tests of `components/host-sdk`, which is out of the build. I did not read those tests or list all users.
- **That `rule_tests.py --check --groups U,UF` counts these names.** I read its header, which says that a test is counted by the start of its name, and did not run it.
- **Whether other places move the revision without a request.** I found the three of 2.6 by reading `rt/driver.rs`. `unbuilt_erasures` changes what is realized, and commits nothing that I saw.
