# Stage 7, step 14: one choice for the whole graph, in the definition
"The page" is `lib/spec/overhaul/call-sites.md`. "The rules" are `lib/spec/rules/computation-graph.md`. "Line
n" is a line of `lib/spec/rules/decisions.md`. `contracts/` is `components/contracts/src/`, `def/` is
`lib/src/definition/`, `mgmt/` is `lib/src/management/`. `[step 11a: ...]` marks what is still in work.
`[form: ...]` waits for the answer to open point 1.
## What this step is
Example: `orders` -> `big-orders` -> `email`, with the store `disk`. A graph is a memory graph, which stores
none of the data that flows, or a logged graph, which stores all of it in one store.
**Today** a definition cannot say which one it is, and every graph is a memory graph.
**The design**: M1, L1, L2, L5 and C7 of the rules, and lines 24, 25, 41, 61, 62 and 93. Read them first.
- Line 24: "One choice for the whole graph, not one for each component." Line 93: "A graph logs all of its
  data, or none." L5: "A logged graph refuses a component that the host hands over as an object."
- `lcg.qnt` has one store for the whole graph, `disk`. Its action `logged` puts each step whole on the one
  `line`, and `store` moves the line to `disk`. No component has a store of its own. The constant `AHEAD` is
  `stepsBehind` (L2). Its header leaves L5 out, so no model checks L5.
**The call site** (the page, 3.3 and 4.2; the words are fixed, invent no others):
```yaml
graph: { kind: memory }                                       # the default
graph: { kind: logged, stateStore: disk, stepsBehind: 0 }     # every step is stored as it happens
```
```rust
.with_graph(Graph::logged("disk").steps_behind(100))          // `graph` of the definition, in code
```
**This step** makes the key, the word of the builder and the refusals. It puts no data on disk. Step 15 makes
the one store of the graph, and step 16 makes the graph run on it. `[form: what a host gets for `logged`]`
## What is there
**Nothing of the choice.** `GraphDefinition` (`contracts/definition.rs`) has no field `graph`, and an unknown
key is refused. `DrasiLibBuilder` has no `with_graph`; `api_surface.py` counts it as the one missing method.
`Running::new` (`lib/src/graph/engine/controller/data_flow.rs`) calls `Runner::new`, the memory runner.
Nothing in `lib/src` calls `Runner::logged` (`graph-runner/`).
**How a part of the whole definition travels.** `graph` stands beside `instance` (the page, 4.1), not inside
it. So `defaults` is the pattern to follow. (`instance.retryLimit` is a field in a part that travels already,
so it needed less.) A new part has these places. Those with (!) lose it with no error:
- Read: `GraphDefinition`; `check_structure` checks a YAML text against the generated schema. A
  definition that a program builds as a value skips that check.
- Written as text (!): `to_yaml` (`def/load.rs`) writes only the keys in the list `SECTIONS`.
- Compiled: `Compiler::shape` refuses a `${...}` outside `config` that is not a setting of `instance`.
  `normal_form` (`def/compile/normal.rs`) (!) copies each part by name, and `Compiler::assemble` copies it on.
- Stored: `DesiredInstance` (`lib/src/management.rs`): a `Deserialize` by hand, with a list `FIELDS`.
- Merged: `merge` (`def/compile.rs`) takes `defaults` from the definition, else from `frame` (`def/export.rs`)
  (!), and refuses other `defaults` than the stored ones. `overlay` (`mgmt/apply.rs`) (!) lays it over.
- A host's change: `compile_host` (`mgmt/runtime/hosted.rs`) refuses `instance`, `defaults`, `parameters` and
  `isolation` in `put`. A key that is not in that list is not refused there (!).
- The journal: `mgmt/change.rs` takes a configuration apart into records and puts it together again.
  `GraphRecord` (`contracts/configuration_change.rs`), "the graph's ID and its graph-wide settings", has
  `defaults`. A part that is in no record is lost when the journal is folded (!).
- Exported: `Exporter::definition` and `frame` (`def/export.rs`) (!).
- Two generated schemas, each compared by a test: `graph-definition.schema.json` and
  `configuration-change.schema.json` in `components/contracts/schemas/` (`DRASI_UPDATE_SCHEMAS=1` writes
  them). `definition_schema` begins from the first.
**`stateStore` today.** `Compiler::declare` takes the store of the entry, else `default_store`, else `memory`.
`def/compile/slots.rs` binds the component to it, and `fields_that_do_not_apply` refuses it on a kind that
keeps no state. `defaults.stateStore` is one name or one for each role (`StateStoreDefault`). In a memory
graph a component keeps its indexes there. Its state stays in memory (`lib/src/graph/component_stores.rs`).
**The removed keys.** `WHOLE_GRAPH` (`contracts/definition/removed.rs`) is the text of `publication`,
`admission`, `delivery` and `recovery` on a component: "take it out: what a graph keeps across a failure is
one choice for the whole graph, not a setting of a component". A stored configuration gets the same text.
**The needs of a component.** `ContractType::unmet_needs` (`lib/src/graph/component_type.rs`) says "the graph
cannot keep that in store `disk` yet" for `Need::StateStore`. That is about a memory graph and waits for
"slice 5c" (the comment there). It is not a text of this step.
**The builder.** `entries::merge` (`lib/src/builder/entries.rs`) joins the `with_` entries with the definition
and refuses a name that both have. `build` ignores the definition when the store has a configuration.
**One check that every way passes.** `Check::run` (`def/compatibility.rs`) sees the whole proposed state: at
the build (`seeded`), at the opening of a stored configuration (`check_creation`), at a request, a preview and
`validate` (`prepare_definition`), and at a snapshot (`snapshot_in_use`). It comes after the compiler, so a
fault that the compiler finds is answered alone. `compile`, `normalize` and `export` do not call it.
**Snapshots and put-backs.** A snapshot holds the whole `DesiredInstance`, and `restore_snapshot` puts all of
it in place. A put-back does the same (unit rule 22). So the kind goes back with both, once it is stored.
**Tests that wait.** Five of `lib/tests/management/stories/` are ignored for the logged graph, with three
files `*-logged.yaml` that write `graph: { kind: logged, stateStore: durable }`, without `stepsBehind`.
## Tasks
1. **The key `graph`** is a part of the definition with `kind`, `stateStore` and `stepsBehind`. It is read,
   checked at its own places (`graph.kind`, `graph.stateStore`), and in the schema with a description. A
   definition without it is a memory graph. An unknown kind or key is refused, from YAML and from a value.
2. **It is stored and never lost.** Each place of the list above has it, those with (!) first. It is written
   back as its author wrote it, also when that is the default (as rule 5 of `def/export/tests.rs`).
3. **A merge and a host's change.** A merge may write `graph` only as the instance has it, with a text like
   the one for `defaults`. A definition with no `graph` and one with `kind: memory` say the same choice here.
   A host's `put` cannot write it. A merge into a logged graph takes the stored choice (task 6).
4. **`with_graph(Graph::logged("disk").steps_behind(100))`** on the builder gives the same stored
   configuration as the YAML. It makes a definition when none is given, as `with_source` does. It is refused
   beside a `graph` in the definition, whichever call is first. Its path: open point 5.
5. **`api_surface.py --check`** no longer lists `with_graph`.
6. **A logged graph refuses `stateStore`** on a component, at `continuousModels.big-orders.stateStore`, and in
   `defaults`, at `defaults.stateStore`, also `memory` and also a store for one role. The text says that every
   component of a logged graph keeps its data in the store that `graph` names, and to take the key out. The
   compiler says it, so `compile`, `validate` and a preview do too. A memory graph takes both keys as today.
7. **A logged graph refuses an object of the program** (L5), before acceptance and with nothing stored. The
   text names the component and the way out of the page (3.1): give the type with `with_component_fn` and
   write an entry. Two doors: an entry of the builder, and an `add_` request. `[step 11a: where the builder
   and `DefinitionRequest` hold the `ObjectEntry`, the error of its other refusals, and how a refusal releases
   the object (its task 14)]`. A function of the program (`on_change`) is no object (the page, choice 23).
8. **The text of the four removed keys** `[form: open point 6]`.
9. **`[form: what an instance does with `kind: logged` until step 16]`.** For (b): `Check::run` refuses it at
   `graph.kind`. The text says that a logged graph is not built yet and that `kind: memory` is what runs. It
   is one place, with a comment that names step 16.
10. **The words in the code**: the docs of `GraphDefinition`, of the builder and of `HostChange::put`
    (`mgmt/hosted.rs`), `def/compile.rs` (its header lists the parts), and each sentence of `lib/AGENTS.md`
    and `components/contracts/README.md` that you made wrong.
## Decided for you
- "One key, `graph`, with one shape. The default is `memory`." (the page, choice 29). "Refused on a component
  and in `defaults`." (choice 30). "No component says anything about it." (4.2).
- "A name that is in the definition and in a `with_…` call is refused. So is `with_graph` beside `graph`."
- A component of a memory graph may keep its state in a store: "components in the mcg still have access to
  persisted state stores if they want to use them" (line 41).
- `stepsBehind` counts steps, not time (line 61). "Zero means every hand-over is stored first" (line 25).
- "No component of a logged graph has a store of its own" (`choices.md`, stage 7, step 10).
## Not in this step
The store of the graph, the end of the store of each component, and the needs of a component that the log
meets, `Need::StateStore` and `Need::Archive` (step 15). The logged runner, data on disk, the state of the
store in `status()` (step 16). `.logged()` and `restart()` of the test graph (step 18). The text "cannot keep
that in store ... yet" of a memory graph. Isolation groups in a logged graph (question 4 of the page).
Documents for people.
## Tests
New file `lib/tests/management/graph_kind.rs`, with one `mod` line in `main.rs`. Public API, YAML and builder;
no data flows. The rule is M1 (one choice) unless a line names another. "(b)" marks what open point 1 decides.
- `m1_a_graph_is_a_memory_graph_when_nothing_is_said`: no `graph`, and `kind: memory`; the exports.
- `m1_the_builder_and_the_yaml_say_the_same`: `with_graph` against the YAML. For `logged`: the same answer.
- `m1_with_graph_beside_graph_is_refused`: in both orders of the calls.
- `m1_l1_a_state_store_of_a_component_is_refused_in_a_logged_graph`: `validate` gives exactly the one place.
- `m1_l1_a_state_store_in_defaults_is_refused_in_a_logged_graph`: one name, and one role.
- `m1_a_component_of_a_memory_graph_can_name_a_store`: no fault (line 41).
- `m1_a_merge_and_a_host_cannot_choose_the_kind`: `graph` and `put.graph`; the revision stays.
- `l5_a_logged_graph_refuses_an_object`: at the builder, with its way out, and the object is dropped. The door
  of an `add_` request needs a running logged graph, so with (b) it is tested with step 16.
- `l5_a_function_of_the_program_is_no_object`: the answer for `on_change` has no fault that names it.
- `m1_a_logged_graph_is_refused_until_it_can_run` (b): at the build, `apply`, `preview` and `validate`, at
  `graph.kind`; nothing is stored. Step 16 deletes it.
In the units: `contracts/definition/tests.rs` (each shape, the unknown kind); `def/load/tests.rs` (`to_yaml`);
`def/export/tests.rs` (compile, export, compile, both kinds); `mgmt/change/tests` (the fold of a record);
the two schemas. By reading, `story_7_one_query_in_memory_in_a_graph_on_disk_is_refused` can pass after this
step with (b): then take its `ignore` out.
## Open points for main
1. **What `kind: logged` does until step 16.** `plan.md`: "Ready early, merged only with step 16".
   (a) As the plan. A host: nothing, unless it is merged by mistake; then `logged` gives a memory graph.
   Tests: all of them, in the branch only. Step 16 touches again: every file of this step, for the branch must
   follow steps 11a, 11b and stage 6, step 14.
   (b) All of it now, and one refusal of `logged`. A host: it reads why not, and loses no data. Tests: all but
   a running logged graph (its `export_definition`, an `add_` of an object). Step 16 touches again:
   `def/compatibility.rs`, its test, the docs of `with_graph`.
   (c) As (b), but `with_graph` and L5 wait. A host: the same, from YAML only. Tests: as (b), without the
   builder. Step 16 touches again: as (b), and `builder.rs`, `entries.rs` and the request path.
   The code allows (b): `Check::run` is one place, and `compile` and `export` stay free for steps 15 and 16.
2. **A change of the kind in a running instance**, or of `graph.stateStore` or `stepsBehind`. The models and
   the register have nothing on it; `tutorial-stories.md`, story 7: "The models have no step that moves a
   graph from memory to disk". The page, question 2 (for the owner): (A, recommended there) yes, and every
   component begins again; (B) no; (C) yes, and the data stays. The ignored test
   `story_7_the_whole_graph_moves_to_disk` expects A. Line 93 ("all five queries move to the store, or none")
   does not say how. With 1 (b) it can wait for step 16. With it go: a snapshot or put-back from before the
   change; an instance built with no definition, whose first one says `logged`; `with_graph(logged)` over a
   kept memory configuration, which `build` ignores.
3. **`stepsBehind` left out.** The page leaves it out (2.2), the three story files too, and no text gives a
   default. (a) 0, each step stored as it happens; (b) a number, such as the 100 of the example; (c) refused.
4. **Shapes and stores that no text decides.** `logged` without `stateStore`: a fault, or a default? `memory`
   with `stateStore` or `stepsBehind`: a fault, or ignored? A `stateStore` that no entry declares: T2 says an
   absent part "is never a fault", but T2 is about a component that waits, and here the whole graph would. A
   store that is in memory (`memory` too): the survey says that it "cannot simply be refused", because the
   scripted store of the kit is one. The last two can wait for step 15.
5. **Names.** `drasi_lib::status::Graph` (what `graph()` returns) and `drasi_lib::graph::Graph` exist. The
   page fixes `Graph::logged`, not its path. (a) `drasi_lib::Graph`, beside `Entry` and `Bootstrap`: the name
   is free there; (b) only in `drasi_lib::definition`. `Graph::memory()` is in the survey and not on the page:
   add it? May `stepsBehind` take a `${param:...}`? The limits of `instance` do, `defaults.buffer` does not.
6. **The text of the four removed keys.** The page, 4.6: they "go: `graph`". `choices.md`, 48: they say "take
   it out" "until a logged graph can be declared". With (b) the key is read but `logged` is refused. (a) Name
   `graph: { kind: logged, stateStore: ... }` now; (b) leave the text, and step 16 changes it.
7. **Survey against today.** It gives `unmet_needs` to this step's gap; its text is about a memory graph, and
   the needs of a logged graph are step 15. It misses six places: `load.rs` (`SECTIONS`), `management.rs`,
   `mgmt/{apply, change}.rs`, `mgmt/runtime/hosted.rs` and `contracts/configuration_change.rs`. The page, 4.2:
   a component of a memory graph with a `stateStore` "has" its store on disk; the code makes it wait. In the
   brief of step 11a, "step 14" is mostly stage 6, step 14.
