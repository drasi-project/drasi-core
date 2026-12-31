# Step 29 of the removal: the registry holds component types

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uu/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `op-29`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-4` writes in `graph-flow/` (the logged flow that begins from a store).
- `s7-5` and `o3` write in `graph-runner/` (the stored form of the flow; a watcher in the runner's `Options`).
- `s7-17` writes in `components/scripted/` (a scripted store for crash tests).
- Later, perhaps while you work: `fq3` and `s7-6` in `components/state-stores/*`, `shared-tests/`,
  `core/src/index_cache` and `core-types/src/interface/durability.rs`.
Nobody else writes in `lib/` now. You write in `lib/` and, only where a deletion forces it, in
`components/contracts/`, `components/test-graph/` and `xtask/`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants "outdated duplicate code" and "old dead code" gone and one way for everything. A component
comes into DrasiLib in one way: a component type of the component contract (`drasi_contracts::contract`),
given with `DrasiLibBuilder::with_component::<C>()`. But inside the crate the registry of kinds still holds
objects of `ComponentFactory` (`lib/src/graph/engine/specification.rs`), the trait of the older component
form, with 27 methods. One thing implements it in production code: `ComponentTypeFactory`
(`lib/src/graph/component_type.rs`), which gives a component type the form of a factory "until the registry
holds types". It overrides 14 of the 27 methods; the other 13 answer with their default for every component
there is (`port_formats`, `primary_ports`, `record_namespace`, `query_read_ports`, `pairs_with_source`,
`dependency_slots`, `record_schemas`, `supports_state_reconstruction`, `live_update_modes`,
`validate_update_plan`, `binds_inputs`, `validate_resources`, `validate_scope`), so every branch that asks
one of them has one outcome. Steps 14 to 28 of the removal deleted the older objects, the loops, the pipes,
and the claims and fingerprints in the compiler. This step ends the temporary form: the registry holds
component types, everything asks the type, and the factory trait and what only it needed go. It changes no
behavior of a component and no state change.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (search "factory", "Factory", "claim", "fingerprint",
"LiveAnswer", "live_update_modes", "ConstructionContext": every sentence that names what you remove or
rename is yours to correct, and a sentence that is still true keeps its sense with the new names); the
survey `<work>/.overhaul/surveys/old-path-removal.md` (sections 1.1 and 1.2: every row whose step is 29; the
rows of section 2 that name step 29; the row "Factories and claims" of 3.2; row 29 of 4.2; question 4 of
section 5, answered below); `<work>/.overhaul/scratch/op-27/unreachable-for-29.txt`; the brief of the last
step for the form of the work and of the report: `<work>/.overhaul/briefs/old-path-27.md`; in
`lib/spec/overhaul/call-sites.md` the places that name `with_component`, `with_component_fn`,
`with_plugins` and `add_plugins` (the public API that must hold after this step); the rules G6, UF4, B7,
K2, K4, T2, D2 and P10 in `lib/spec/rules/computation-graph.md`. The survey was written before steps 14 to
28: where it and the code of your tree differ, the code is right, and its line numbers are out of date.

## First, before you delete (at most 40 minutes): who asks a factory what

Write `<work>/.overhaul/scratch/op-29/methods.md`: one row for each of the 27 methods of `ComponentFactory`, and
for each field or method of `FactoryDescriptor`, `ConstructionContext`, `DeclareContext`,
`ComponentUpdateContext` and `ComponentConstruction` that a caller reads. The columns: the callers in
production code (file and function; not tests); what `ComponentTypeFactory` answers today (from the type, a
constant, or the default of the trait); the verdict. The verdict is one of: "the type answers" (the new
form keeps one method for it), "one outcome" (every caller loses the question and the branch that cannot
happen), "no caller" (it goes). This table decides what the new form has: a method stays only with a caller
in production code and an answer that can differ between two types.

## What the code is after this step

1. **One description of a component type.** One object-safe trait in `lib/src/graph/component_type.rs`,
   private to the crate, with only the methods that your table keeps, implemented once for every
   `C: contract::Component`. Name it for what it is, a type: no name that stays says "factory". What
   `with_component::<C>()` and `with_component_fn` put into the registry is that. The built-in components of
   the program (`lib/src/application/`) are on the contract and come in the same way.
2. **The registry holds types.** `FactoryRegistry` (`lib/src/graph/engine/topology.rs`) maps a kind to the
   description of its type; give it and `graph/engine/registry` names without "factory" (one word for the
   same thing everywhere). `PluginSet` (`lib/src/builder/plugins.rs`) is public and stays object-safe: its
   method `component_factories` becomes `component_types` and returns the registry of types; its two other
   methods stay as they are. The Host SDK implements `PluginSet` and is out of the build: do not edit it.
3. **Everything asks the type.** The compiler (`definition/compile*`), check point 1
   (`definition/compatibility`), `graph/component_stores.rs`, the planner of a change
   (`management/runtime/update_planning`, `graph/engine/update_plan`) and the engine where it builds an
   object call the methods of the description directly. `is_of_contract()` has one answer: each branch for
   the other answer goes. `ConstructionContext` goes: what the build of an object of the contract reads from
   it becomes arguments or one small struct.
4. **The plan of an update is what the type says it loses.** `plan_by_loss` stays and is the whole plan
   (G6: the change loses nothing, the object, or the data; a refused update is Failed; a component that is
   not built is built from the new settings). What goes where no component can reach it any more: the class
   of a change from fingerprints, the live answers (`LiveAnswer`), `live_update_modes`,
   `supports_state_reconstruction`, `validate_update_plan`, `cascade_rebuilds` (the flow does it: a reader
   of a sender that begins again begins again, B7), `accepted_domain_changes`, `assess_resource_updates`,
   `fingerprint_change`, `retained_interface`, `starting_state`, `validate_live_update`,
   `rebuild_waits_for_producers`. Careful: the stored form of an accepted update and its completion (the
   journal, `pending_updates`, `complete_updates`, `held_updates`, the boundaries) is used by the path that
   stays. Keep what has a maker and a reader. If a variant of a stored type loses its last maker, it goes
   from the type, and a stored configuration that holds it is refused with a text that says what to do
   (`drasi_contracts::definition::REMOVED_KEYS` and `lib/src/management/removed.rs`, as step 27 did for the
   pipes): never drop it silently.
5. **Goes whole**, with its tests: `graph/engine/controller/compatibility` (what `realize` needs of its
   `bind` stays as a line there); `GraphConfigurationSnapshot` in `graph/engine/configuration`
   (`export_definition` is the one export); `observe_resources` in `graph/engine/resources` and its command;
   the registry's `configuration_snapshot`, its schema reader and the live answers of older objects; each
   command of `graph/engine/controller/command.rs` that nothing sends any more; `record_schemas`; the
   claims that only a factory made or read (`bound_claims`, `declare_for_build`, `declare`,
   `kind_capabilities`, `InstanceDeclaration`, `KindCapabilities` and what is beside them), `PortFormat*`,
   `PortPrimaries`, `InputBinding`, the fingerprint types.
6. **The public names** of the row "Factories and claims" of the survey (3.2) go from `drasi_lib::graph`
   and from the crate root when nothing in the build uses them. In `drasi-contracts` delete only what no
   crate of the build uses (step 27 found that plugins in the build still use some names there): list what
   stays there and who uses it.

## What stays

- What a store gives a component and what a component needs of it (T2, D2: `Compiler::fits_in_memory`,
  `StateStore::has_archive`, the waits `Need::…`, `unmet_needs`, `uses_slot`): the type answers, and the
  tests `k4_…`, `t2_…`, `d2_…` pass unchanged. If the claims of a resource handle
  (`ResourceHandle::with_claims`, `state_store_claims`, `check_dependency`) still have a reader for a
  component of the contract, they stay: say in the report which reader. If they have none, they go.
- The settings with references and placeholders, `ResourceHandle`, `ComponentSpecification`, and the tests
  of secrets and their placeholders.
- The providers of resources (`definition::ProviderRegistry`: stores, secret stores, identity providers)
  are not component factories. They are not this step.
- Isolation groups: `lib/tests/management/isolated_scope.rs` plays a bridge with an object of
  `ComponentFactory` (`UnusedBridge`). The bridge comes back at stage 9. Keep the subject of that test file
  (T2 in the scope of a group) with the least change that compiles: a type of the scripted components in
  the place of the factory where that works, and where a test needs a factory that nothing can be any
  more, delete that test with its line. Say what you did.
- Question 4 of the survey (data that a kind keeps outside a store) is decided: the framework lists no
  data outside its stores. The outside system is the component's job, and its `dispose` with erase is the
  one call for it. Nothing of that is left on the trait today; do not add it to the new form.

## Tests

- The tests of DrasiLib as a host uses it (`lib/tests/management/drasilib_unit.rs`, `drasilib_api.rs`,
  `new_data_path.rs`, `stores.rs`, `real_query.rs`, the larger graphs and the stories) pass unchanged: they
  prove that nothing a host sees moved. Change none of them, except a name that this step renames.
- A test that implements `ComponentFactory` to play a component, or that tests a claim, a fingerprint, a
  live answer, a plan of a factory or `observe_resources`: if its subject is a rule or an example of the
  page, a test with the rule's name exists on the scripted components or you write it there; otherwise it
  is deleted with one line in `lib/spec/overhaul/deleted-tests.tsv`. The survey rows name them
  (`graph/engine/specification/tests`, `graph/engine/update_plan/tests`, `graph/engine/tests/port_formats`,
  `reconciliation/resource_observation`, `graph/component_description`, `management/managed_identity/updates`,
  `graph/runtime/tests`, `management/runtime/update_planning`). `python3 lib/spec/overhaul/rule_tests.py`
  says `111 rules: 106 with a test, 5 without` before you start: it must not say fewer with a test after.

## If it does not fit

After the table, if the whole looks like more than your budget: do points 1, 2, 3, 5 and 6 completely,
with every final run, and leave of point 4 what is not needed to compile, with a list in
`<work>/.overhaul/scratch/op-29/left.md` (file, function, why it can go). A part that is whole and green is
worth more than a whole that does not compile. Also write `<work>/.overhaul/scratch/op-29/for-30.txt`: what
you saw that the last step must take (a re-export without a user, an inner type that is `pub`, a
dependency of `lib/Cargo.toml` without a user).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-29-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-29/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-continuous-model-query --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-continuous-model-query --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-continuous-model-query --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-continuous-model-query -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
  Also `cargo check --locked --workspace --all-targets` and `python3 lib/spec/overhaul/api_surface.py`
  (give its two lines before and after).
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The table of the methods in three numbers (the type answers, one outcome, no caller) and the methods of the new description. The new names (the description, the registry, the method of `PluginSet`). What went, by file or folder, in lines. The public names that went, and what stays in `drasi-contracts` with its user. Whether a stored form changed, and how the older one is refused. What you left of point 4, if anything. What is for step 30. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
