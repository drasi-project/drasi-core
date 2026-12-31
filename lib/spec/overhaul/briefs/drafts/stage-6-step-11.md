# Stage 6, step 11: an object of the program
"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "The page" is `lib/spec/overhaul/call-sites.md`.
"AoN" is all-or-nothing. `rt/` is `lib/src/management/runtime/`, `ctl/` is `lib/src/graph/engine/controller/`.
`[step 8: ...]` and `[step 10: ...]` mark what is still in work. "Open n" is a point at the end.
## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. The program has
a mail client that no definition can describe, so it builds the object of `email` itself and hands it over.
**Today** no host can do that. `.provide(batch)` exists, but it takes types and resources and no object.
**The design**: rules 11, 12, 18, 30, 31, 44 to 49, 51, 53. Read them first, and in `drasilib_unit.qnt`:
- `accept`, `sendable`, `answer` (its order), `putBack`, `requestStart`, `requestRetry`, `start`,
  `takeSnapshot`, `canExport`; `aSuppliedObjectIsNotBuiltAgain`, `noSnapshotWithASuppliedObject`,
  `keepingEndsAtTheFirstSuppliedObject`. `unit_change.qnt` says nothing about supplied objects.
**The call site** (the page, 3.1; follow it word for word):
```rust
let email = Entry::object(Email::new(client)).input("big-orders").bootstrap(Bootstrap::None);
core.add_reaction("email", email).ending_persistence().await?;
```
**This step** makes `Entry::object` on the one request path and removes `provide` and the batch. Step 14 makes
the keeping of the configuration end at such an object (U7). Where the line between them is: open 5.
## What is there
- `lib/src/management/request.rs`: `ChangeRequest::provide(ComponentBatch)`. No other word for an object.
- `lib/src/lib_core/api.rs`: `DrasiLib::carry_out` sends a batch on a way of its own (`accept_found` with
  `AuthoringOperation::Provided`), only with an empty merge and no word. `preview_action` refuses it.
- `rt/prepare.rs`: `Driver::accept` puts the batch into `Basis::pending_bindings`. `prepare_bound_batch`
  REFUSES a component without a recipe ("has no supplied object"), and `TopologyBindings`
  (`lib/src/graph/engine/topology.rs`) has no field for one. So a batch carries types and resources only.
- `ComponentConstruction::External { binding }` (`topology.rs`) means "supplied". No request brings one in,
  and these refuse it: `declaration` and the check in `ctl/reconcile/prepare.rs`, `build_resolved`,
  `Driver::commit_prepared`, and in a persistent instance `normalize_for_store` (`rt/definitions.rs`) and
  `reconstruction` (`lib/src/definition/compatibility.rs`). The journal can store it.
- `NodeObject` (`lib/src/graph/engine/node.rs`) has no form for an object that waits for its `initialize`.
- The base for code beside an entry: `IntoEntry::into_entry` (`lib/src/builder/query.rs`), `Program::give`,
  `take_back` and the trait `Builds` (`lib/src/application.rs`).
- The contract has `Component::into_object`, `ComponentObject` and `ComponentType::of::<C>()`.
  `Component::ports` needs the settings. `Entry` (`components/contracts/src/definition/written.rs`) is cloned.
- A host reads `ComponentInfo::supplied` and `kind: Option<String>` (`lib/src/status.rs`). No `Ended` yet.
- An export refuses a supplied object (`lib/src/definition/export.rs`), as `DrasiError::InvalidConfig`.
  `save_snapshot` has no such check, in the API, the driver or the memory store.
- `without_removals` (`rt/apply.rs`) and `waiting_readers` (`rt/hosted.rs`) refuse a removal when a supplied
  object reads the removed component. T3 says "a removal is never refused".
- `cannot_build_again` (`rt/update_planning.rs`) refuses `replace` and `begin_again` for a supplied object.
  `ctl/event_loop.rs` never builds one again, after a failed creation or a panic.
- **Fault 1** of step 9a: `Driver::accept`, the test `expected != self.basis.current.revision`; it answers
  through `reject`, which cleans up. **Fault 2**: the end of `Driver::accept`, the arm with
  `pending_bindings.retain(..)`: only the objects of the refused request go. By reading: a `?` between the two
  (such as `ids.finish()?`) leaves without `reject`, and that batch is cleaned up only at the shutdown.
- `Driver::realize` takes ALL of `pending_bindings`, whatever configuration it carries out. During an open
  change that is the one from before (`CommittedConfiguration::for_the_graph`).

**What goes, with its callers in the build:**
- `ChangeRequest::provide`, `RequestOptions::provided`: `api.rs`; the docs of `lib/src/lib.rs` and
  `lib/src/lib_core.rs`; the tests `rt/tests/journal.rs`
  (`a_word_for_a_component_whose_object_the_program_supplied_is_refused`) and
  `rt/tests/close/shutdown_outcome.rs` (`pending_resource_cleanup`).
- `AuthoringOperation::Provided` (`lib/src/management/runtime.rs`), `prepare_bound_batch`: also
  `rt/tests/open_change/refused.rs` (`u5_every_other_definition_is_refused_while_a_change_is_open`).
- `ComponentBatch` (`lib/src/graph/instance/components.rs`, public): also `PendingComponents`, `retain`,
  `reject_components` (`lib/src/graph/instance.rs`), `merge`, `check_merge`
  (`lib/src/graph/runtime/managed.rs`), `Driver::realize`; and `batch_of`
  (`lib/src/test_fixtures/scripted.rs`), `startup_binding_batch` (`ctl/reconcile/tests.rs`).
- `TopologyBindings` stays (the driver uses it). Out of the build, not touched: two benches, `examples/`,
  `lib-integration-tests`, the tests of `components/host-sdk` and `instance-host`, the guides in `lib/docs/`.
## Tasks
1. **`Entry::object<C: Component>(object: C) -> ObjectEntry`**, with `.input`, `.state_store` and
   `.bootstrap(Bootstrap)` (the page, 5). `ObjectEntry` is a type of its own: it is not cloned and not text.
   `add_source`, `add_continuous_model`, `add_reaction` and the three `with_` methods of the builder take it.
2. **One request path** (rule 30; choice 24 of the page). The object goes beside its entry through
   `DefinitionRequest`, with the checks, the order of `answer`, the revision and the journal entry of every
   other addition. The ID comes from DrasiLib: no host needs `allowExternalComponentIds` for it.
3. **The role and the ports come from the type `C`.** An object under the wrong role is a fault at its place.
   `C` need not be registered; a registered type builds no object here either. Settings: open 4.
4. **The graph runs its life** (rule 44): `initialize` once, then start, stop and `dispose`, with the data
   flow, waits and states of every component. No `build` of its type is called.
5. **It is not built again** (`aSuppliedObjectIsNotBuiltAgain`). After a failed `initialize` it stays
   CreationFailed: no start, no retry, no start of the instance and no own retry of the graph tries again. The
   list of what needs fixing does not say "retry" for it. A Failed one whose object is whole can be started.
6. **A later change of others is taken** (rule 47): with `email` supplied, a merge that adds `audit` or
   changes `big-orders` is accepted, also when `email` reads what it changes.
7. **A removal is never refused** (T3, P5). `email` is removed like any component. When `big-orders` is
   removed, `email` keeps its input as written, is Blocked, and starts when `big-orders` is back.
8. **A full definition** that does not name `email` removes it. One that names it: open 1.
9. **No export and no snapshot while the instance holds one** (`canExport`, `takeSnapshot`):
   `DrasiError::HoldsSuppliedObject` for `export_definition` and `save_snapshot`. Both work again after its
   removal. To apply an older snapshot removes `email`.
10. **An instance whose store is on disk.** Without `.ending_persistence()` the request is refused with
    `DrasiError::WouldEndPersistence`; nothing is stored. With the word: open 5. Every request takes it.
11. **An AoN change can bring an object** (rule 18; `accept` takes `provided` in both modes). `[step 10: the
    refusal of the word for a supplied batch]` goes with the batch. The object is the staged object of its new
    node (rule 57): `[step 8: a node that waits for its change]`. A failed `initialize` puts the change back.
12. **An object waits for its own change.** While the change is open, nothing that gives the graph the
    configuration from before may take, use or clean up the object (see `Driver::realize`).
13. **A put-back** removes the added `email` and its object. An AoN change that REMOVES a supplied `email` and
    is put back keeps the same object (`putBack`: `leaving: false`; rule 34).
14. **Every refusal has one way out for its object**, after both faults and for each `?` in between. A refusal
    touches only the objects of its own request. What the way out does with the object: open 2.
15. **A repeated request** with the same request ID gets its receipt (rule 11, `Repeated`), also after the
    component is there. Today such a request is refused ("cannot replay a consumed request").
16. **The list "What goes" is gone**, with no alias. The tests that hold a shutdown open with a batch keep
    what they show, by another way. A test that leaves is in `deleted-tests.tsv`.
17. **The text**: `lib/AGENTS.md` (`.provide(batch)`, "Already constructed objects"), the docs of `lib.rs`,
    `lib_core.rs`, `request.rs`. They say that the program does not start the object (44).
18. **`api_surface.py` says the same before and after**: it sees only methods of `DrasiLib` and its builder.
## Decided for you
- "There is no second request form" (the page, choice 24). "Entries, or `Entry::object`" take the place of
  `with_components` and `with_component_batch_factory` (the page, 3.3).
- "The program hands the object over configured and not started" (rule 44). "A staged object is not persisted,
  and an export of the definition does not hold it" (rule 51).
- "Components can still keep data in a store on disk" (rule 46): `.state_store("disk")` is allowed. An open
  AoN change refuses a supplied object like every other definition (rule 53).
- "`apply_operations`, which only the isolation host calls, stays until stage 9" (`choices.md`).
- A supplied object in an open change "takes its update in place or the preparation fails with that cause;
  step 11 decides the rest" (`choices.md`, stage 6, step 8).
## Not in this step
The graph's half of an AoN change. A logged graph, which refuses an object (register line 62, L5): stage 7,
step 14, with `with_graph`. `add_plugins`. `apply_operations` (stage 9). Plugins of components, crates out of
the build, documents for people. What step 14 makes (open 5).
## Tests
New file `lib/tests/management/supplied.rs`, with one `mod` line in `main.rs` (public API, components with
counters and gates, no sleep). The two tests of the faults go to `rt/tests/`.
- `u7_a_supplied_object_runs_like_any_other`: each hook in its turn, a row, one `dispose`, no `build` (44).
- `u7_a_registered_type_does_not_build_a_supplied_object`: `C` is also given with `with_component` (rule 45).
- `u7_a_builder_takes_an_object`: `with_reaction`, in memory (the page, 3.3).
- `u7_a_failed_object_is_not_built_again`: also not by a start of the instance (the property of that name).
- `u7_a_definition_of_others_is_still_taken`: a merge changes `audit` beside `email` (rule 47).
- `u7_a_supplied_reader_waits_for_its_producer`: Blocked, then Running on the same object (T3, P5).
- `u7_an_absent_name_in_a_full_definition_removes_it`: `dispose` comes with the erasure (rule 13).
- `u8_no_snapshot_and_no_export_while_an_object_is_held` (`noSnapshotWithASuppliedObject`, `canExport`).
- `u7_a_keeping_instance_refuses_it_without_the_word`: `WouldEndPersistence`, the same revision (the page).
- `u7_a_repeated_request_gets_its_receipt` (rule 11, `Repeated`).
- `u7_a_refusal_for_a_wrong_revision_releases_its_object`: **fault 1**. Released before the answer.
- `u7_a_refusal_keeps_the_object_of_an_earlier_request`: **fault 2**. The graph has not taken the object of an
  accepted request yet; a later request with an object is refused in `commit_prepared`; the first object stays
  and runs. By reading, an open AoN change gives this state until 9b.
- `u7_a_refused_name_releases_its_object`: `NameTaken`; the present `email` goes on.
- `u5_an_all_or_nothing_change_brings_an_object`: applied; a failed `initialize` puts it back (rules 20, 57).
- `u5_a_start_during_an_open_change_leaves_its_object` (task 12; rule 58).
- `u5_a_put_back_keeps_a_supplied_object_that_was_to_be_removed` (rule 34, `putBack`). The three `u5_` tests
  need `[step 8]`, 9b and `[step 10: .all_or_nothing(limit)]`.
## Open points for main
1. **A change of a supplied component other than its removal** (inputs, store, an entry or a new object under
   its name, `replace`, `begin_again`, a start after a panic damaged it). The model leaves it out
   (`sendable`). `choices.md`: both words are refused, "step 11 comes back to it". The page: "Any request
   takes them". The code: "require explicit removal and addition". (a) Refuse all but a removal; (b) take what
   the object can take in place; (c) also a new object under the name.
2. **Does the graph dispose an object that it never initialized** (refused, put back, removed while Pending)?
   Rule 44: the graph disposes it "from then on". `component_state.qnt`, `beginDispose`: the hook only when an
   initialized object exists. `choices.md`: a cut build "always disposes the object that it made". (a) Dispose
   with `Data::Keep`; (b) only drop; (c) dispose once accepted, drop when refused. Also for task 15.
3. **The kind that a host reads.** The models have none. `choices.md`: "stage 6.3 decides". `status.rs`: None.
   (a) None; (b) `C::KIND`, with `supplied: true`; `other_kinds` (AoN) then sees another kind under the name.
4. **The settings of the object.** `Component::ports` needs them, the page gives none, `plan.md` sends it to
   the owner. (a) Ask with empty settings, refuse a kind that needs one; (b) a word for them on `ObjectEntry`;
   (c) a type that is its own settings answers for itself, others as (a).
5. **The line between 11 and 14.** Step 10's brief gives `.ending_persistence()` "and its errors" to 11; the
   survey gives `Ended` and the refusals of snapshot and export to 14. This draft has both errors here. In a
   keeping instance, with the word: (a) 11 still refuses until 14; (b) 14's first half comes with 11. For 14:
   by `accept` and `putBack` the keeping ends at the acceptance, and a put-back does not bring it back.
6. **The builder of an instance that keeps its configuration** has no place for the word (`plan.md`: for the
   owner). (a) Refuse the object there; (b) a word on the builder or on `ObjectEntry`. And when the store has
   a configuration, so that the builder's entries are not used?
7. **AoN for a host's own components and "make permanent".** `[step 10]` refuses it "until" this step. Rule
   18: "Each request". The model leaves owners out. (a) Take it; (b) refuse. May `HostChange::put` have one?
8. **Two objects, or an object with other changes, in one request.** The model allows it (`provided` is a
   set); the page shows one `add_` call. (a) One for each request, with no preview (rule 12); (b) a `Request`
   word.
9. **A supplied object whose store is absent or leaves** (P6 disposes it; nobody can build it again). The
   model leaves it out. (a) It fails for good; (b) refuse the removal of the store.
10. **Survey against today.** `ConstructedComponent::of_contract` is gone, and no door for an object is left.
    Size: 18 tasks and 16 tests against 700 lines and 7. Cut off 11 to 13 (AoN)? They need 8 and 9b; `plan.md`
    names 6 and 10. The register has only line 62 on such an object.
