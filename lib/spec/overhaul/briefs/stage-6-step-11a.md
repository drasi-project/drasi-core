# Stage 6, step 11a: an object of the program

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vl/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 5 processors, also for
repeated runs: never run more than 5 test programs at once.
Your name for messages and labels is `s6-11a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/management/runtime/open_change.rs`, its tests and the turns of `Driver`
  for an open change. In `lib/src/management/runtime/driver.rs` change only what your tasks name.
- One engineer works in `lib/src/graph/engine/controller/` ("to run" as one fact) and takes the field
  `Graph::deferred_activation` out of `lib/src/graph/engine.rs` and `engine/builder.rs`. In those two files
  and under `controller/` keep your change small and in one place, and say in the report where it is.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "The page" is `lib/spec/overhaul/call-sites.md`.
"AoN" is all-or-nothing. `rt/` is `lib/src/management/runtime/`, `ctl/` is `lib/src/graph/engine/controller/`.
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
**This step (11a)** makes `Entry::object` on the one request path and removes `provide` and the batch, for an
instance that keeps its configuration in memory. An instance that keeps it on disk refuses an object until
step 14 makes the keeping end (U7). Step 11b brings an AoN change that adds or removes such an object.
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
   One `ObjectEntry` holds one object, and one `add_` request brings one; a builder takes one in each `with_`
   call. `core.apply` and `Request::merge` take a definition, which is text, so they bring none.
2. **One request path** (rule 30; choice 24 of the page). The object goes beside its entry through
   `DefinitionRequest`, with the checks, the order of `answer`, the revision and the journal entry of every
   other addition. The ID comes from DrasiLib: no host needs `allowExternalComponentIds` for it.
3. **The role and the ports come from the type `C`.** An object under the wrong role is a fault at its place.
   `C` need not be registered; a registered type builds no object here either. The ports are asked of
   `C::ports` with the settings that `C::Settings::from_json` reads from an empty object. When that fails, the
   request is refused before acceptance, with that error as the cause and the way out (register the type and
   write an entry). Add no word for settings and no method to the contract.
4. **The graph runs its life** (rule 44): `initialize` once, then start, stop and `dispose`, with the data
   flow, waits and states of every component. No `build` of its type is called.
5. **It is not built again** (`aSuppliedObjectIsNotBuiltAgain`). After a failed `initialize` it stays
   CreationFailed: no start, no retry, no start of the instance and no own retry of the graph tries again. The
   list of what needs fixing does not say "retry" for it. A Failed one whose object is whole can be started.
6. **A later change of others is taken** (rule 47): with `email` supplied, a merge that adds `audit` or
   changes `big-orders` is accepted, also when `email` reads what it changes.
7. **A removal is never refused** (T3, P5). `email` is removed like any component. When `big-orders` is
   removed, `email` keeps its input as written, is Blocked, and starts when `big-orders` is back.
8. **A full definition** that does not name `email` removes it. Every other change of `email` is refused
   before acceptance, with the way out "remove it and add it again", as the code does today for every
   component whose kind changes under one name (`rt/update_planning.rs`): a definition, whole or partial,
   that gives the name an entry; other inputs, another store or another way to start; the words `replace` and
   `begin_again` (`cannot_build_again`). A second `add_` request under a name that is taken is `NameTaken`.
9. **No export and no snapshot while the instance holds one** (`canExport`, `takeSnapshot`):
   `DrasiError::HoldsSuppliedObject` for `export_definition` and `save_snapshot`. Both work again after its
   removal. To apply an older snapshot removes `email`.
10. **An instance that keeps its configuration on disk.** Without `.ending_persistence()` the request is
    refused with `DrasiError::WouldEndPersistence`; nothing is stored. With the word it is refused too until
    step 14, before acceptance, with a text that says that the end of the keeping is not built yet. Every
    request takes the word; in an instance that keeps nothing on disk it changes nothing. The builder of an
    instance that keeps its configuration refuses an object in its entries, with the way out "add it after
    the build, with `.ending_persistence()`".
11. **An AoN request with an object is refused before acceptance**, with the word named: step 11b brings
    it. Step 10 refuses the AoN word for `.provide(batch)`, for `Request::host` and for "make permanent"
    (`DrasiLib::request_mode`, `lib/src/lib_core/api.rs`). The refusal for the batch becomes the refusal for
    an object; the other two stay as they are.
12. **The kind that a host reads** is `C::KIND`, with `supplied: true` (`ComponentInfo`, `lib/src/status.rs`).
13. **Its store.** `.state_store("disk")` is allowed (rule 46). While `disk` is absent at the hand-over,
    `email` waits and is not initialized. When `disk` leaves, the object is disposed like every object that
    was built with it (P6), and nothing can build it again: `email` has failed for good, and the list of what
    needs fixing says so from that moment, with the way out "remove it and add it again". Every change of
    its state is one that the table of `component_state.qnt` has: add no transition.
14. **Every refusal has one way out for its object**, after both faults and for each `?` in between. A refusal
    touches only the objects of its own request. An object that was never initialized is dropped and gets no
    `dispose` (`component_state.qnt`, `beginDispose`: the hook only for an object that was initialized): after
    a refusal, and after a removal while it waits. One that was initialized is disposed, as every component.
15. **A repeated request** with the same request ID gets its receipt (rule 11, `Repeated`), also after the
    component is there. Today such a request is refused ("cannot replay a consumed request"). The object of
    the repeated request is dropped unused.
15b. **A preview** of a request with an object answers like every preview (rule 12): it needs only the entry
    and the type. It stores nothing, and the object is dropped unused.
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
- The ten picks of `main` on the open points of the draft are in `choices.md` ("An object of the program
  (stage 6, step 11)"). The tasks above have them; where a task and that bullet differ, tell `main`.
## Not in this step
The graph's half of an AoN change. A logged graph, which refuses an object (register line 62, L5): stage 7,
step 14, with `with_graph`. `add_plugins`. `apply_operations` (stage 9). Plugins of components, crates out of
the build, documents for people. An AoN change with an object, and the AoN word for a host's own components
(step 11b). The end of the keeping, `Ended` in the status, the last revision on disk (step 14).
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
  and runs. Make that state with the means of the driver's tests (a gate). If no means gives it without an
  AoN change that brings an object, say so in the report: the test then comes with step 11b.
- `u7_a_refused_name_releases_its_object`: `NameTaken`; the present `email` goes on.
- `u7_every_other_change_of_it_is_refused`: an entry under its name, other inputs, `replace`, `begin_again`.
- `u7_an_object_that_was_never_initialized_gets_no_dispose`: a refusal, and a removal while it waits.
- `u7_a_host_reads_the_kind_of_its_type` (task 12).
- `u7_a_type_that_needs_a_setting_for_its_ports_is_refused`: the cause and the way out (task 3).
- `u7_a_preview_uses_no_object`: the answer of the preview, no hook, nothing stored (rule 12).
- `u7_a_keeping_instance_refuses_it_until_the_keeping_can_end`: with the word. Step 14 turns it around.
- `u7_the_builder_of_a_keeping_instance_refuses_an_object` (task 10).
- `u7_an_all_or_nothing_request_with_an_object_is_refused`: the word is named. Step 11b turns it around.
- `u7_an_object_whose_store_leaves_has_failed_for_good`: one `dispose`, no build, the cause is named (P6).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-11a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-11a/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`, and `cargo nextest run --locked -p drasi-contracts --features schema`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u7_/) | test(/u8_/)' --stress-count 20`.

## Report (final message, at most 30 lines)

The call site first: a program that hands over an object of its own, reads its state and removes it, as a host writes it. What you built for each task, in one line each. Where the object is kept between the acceptance and the moment the graph takes it. What `api_surface.py` counts before and after. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
