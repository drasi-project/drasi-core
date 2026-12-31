# Stage 7, step 14: one choice for the whole graph, in the definition

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vv/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s7-14`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer builds the door for an object of the program (stage 6, step 11a): `lib/src/builder/` (the
  `with_` methods and `entries.rs`), `lib/src/management/request.rs`, `lib/src/lib_core/api.rs` and
  `lib/src/management/runtime/prepare.rs`. In `lib/src/builder/` add only `with_graph` and what it needs, in
  one place, and say in the report where it is.
- One engineer works in `lib/src/management/runtime/open_change.rs` and the turns of `Driver` for an open
  change, and may change the entry of a put-back in `lib/src/management/journal.rs`. In the journal and in
  `lib/src/management/change.rs` keep your change to the record of the graph.
- One engineer works in `lib/src/graph/engine/` ("to run" as one fact). Change nothing there.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"The page" is `lib/spec/overhaul/call-sites.md`. "The rules" are `lib/spec/rules/computation-graph.md`. "Line
n" is a line of `lib/spec/rules/decisions.md`. `contracts/` is `components/contracts/src/`, `def/` is
`lib/src/definition/`, `mgmt/` is `lib/src/management/`.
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
the one store of the graph, and step 16 makes the graph run on it. Until step 16 an instance refuses
`kind: logged` and says why (task 9). So no host gets a memory graph where it asked for a logged one.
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
   The shapes: `logged` needs `stateStore`, and one that leaves it out has a fault at `graph.stateStore`.
   `stepsBehind` left out is 0: every step is stored as it happens. `memory` with `stateStore` or with
   `stepsBehind` has a fault at that key: a key that does nothing is refused, as `fields_that_do_not_apply`
   does for a component. None of the three takes a `${...}`. Whether an entry declares the store that
   `stateStore` names is NOT checked here: an absent part is never a fault (T2), and step 15 makes the graph
   wait for it.
2. **It is stored and never lost.** Each place of the list above has it, those with (!) first. It is written
   back as its author wrote it, also when that is the default (as rule 5 of `def/export/tests.rs`).
3. **A merge and a host's change.** A merge may write `graph` only as the instance has it, with a text like
   the one for `defaults`. A definition with no `graph` and one with `kind: memory` say the same choice here.
   A host's `put` cannot write it. A merge into a logged graph takes the stored choice (task 6).
4. **`with_graph(Graph::logged("disk").steps_behind(100))`** on the builder gives the same stored
   configuration as the YAML. It makes a definition when none is given, as `with_source` does. It is refused
   beside a `graph` in the definition, whichever call is first. The type is `drasi_lib::Graph`, beside
   `Entry` and `Bootstrap`; follow how those two are made and where they live. Add `Graph::memory()`, the
   default said in code, as `kind: memory` says it in YAML. `drasi_lib::status::Graph` and
   `drasi_lib::graph::Graph` keep their names and paths; if the new name cannot stand at the root of the
   crate beside them, stop and tell main before you choose another.
5. **`api_surface.py --check`** no longer lists `with_graph`.
6. **A logged graph refuses `stateStore`** on a component, at `continuousModels.big-orders.stateStore`, and in
   `defaults`, at `defaults.stateStore`, also `memory` and also a store for one role. The text says that every
   component of a logged graph keeps its data in the store that `graph` names, and to take the key out. The
   compiler says it, so `compile`, `validate` and a preview do too. A memory graph takes both keys as today.
7. **L5 is not in this step.** A logged graph refuses an object of the program. But no instance takes a
   logged graph until step 16 (task 9), and the door for an object is in work now (stage 6, step 11a). Step
   16 brings that refusal. Build nothing for it here.
8. **The text of the four removed keys** (`WHOLE_GRAPH`) stays as it is. A text never names a key that an
   instance refuses (`choices.md`, 48). Step 16 makes it name `graph`.
9. **Until step 16 an instance refuses `kind: logged`.** `Check::run` refuses it at `graph.kind`. The text
   says that a logged graph is not built yet and that `kind: memory` is what runs. It is one place, with a
   comment that names step 16. `compile`, `normalize`, `to_yaml` and `export` take a logged definition with
   no fault, so that steps 15 and 16 can use them. So the kind of a running instance cannot change in this
   step: build nothing for such a change, and write no text about it.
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
- By main, on what the draft left open (these are in `choices.md` of the main tree, not in your copy):
  an instance refuses `kind: logged` until step 16; L5 comes with step 16; `stepsBehind` left out is 0;
  `logged` needs `stateStore`; `memory` takes neither `stateStore` nor `stepsBehind`; no `${...}` in `graph`;
  the type is `drasi_lib::Graph`, with `Graph::memory()`; the text of the four removed keys stays.
## Not in this step
The store of the graph, whether the store that `graph` names is declared or can hold a log, the end of the
store of each component, and the needs of a component that the log meets, `Need::StateStore` and
`Need::Archive` (step 15). The refusal of an object of the program in a logged graph (L5), a change of the
kind of a running instance, the new text of the four removed keys, the logged runner, data on disk and the
state of the store in `status()` (step 16).
`.logged()` and `restart()` of the test graph (step 18). The text "cannot keep
that in store ... yet" of a memory graph. Isolation groups in a logged graph (question 4 of the page).
Documents for people.
## Tests
New file `lib/tests/management/graph_kind.rs`, with one `mod` line in `main.rs`. Public API, YAML and builder;
no data flows. The rule is M1 (one choice) unless a line names another.
- `m1_a_graph_is_a_memory_graph_when_nothing_is_said`: no `graph`, and `kind: memory`; the exports.
- `m1_the_builder_and_the_yaml_say_the_same`: `with_graph` against the YAML. For `logged`: the same answer.
- `m1_with_graph_beside_graph_is_refused`: in both orders of the calls.
- `m1_l1_a_state_store_of_a_component_is_refused_in_a_logged_graph`: `validate` gives exactly the one place.
- `m1_l1_a_state_store_in_defaults_is_refused_in_a_logged_graph`: one name, and one role.
- `m1_a_component_of_a_memory_graph_can_name_a_store`: no fault (line 41).
- `m1_a_merge_and_a_host_cannot_choose_the_kind`: `graph` and `put.graph`; the revision stays.
- `m1_a_logged_graph_names_its_store`: `logged` without `stateStore`, through `validate`: one fault, at
  `graph.stateStore`.
- `m1_a_memory_graph_takes_no_store_and_no_steps`: each of the two keys, each with its own place.
- `m1_a_logged_graph_is_refused_until_it_can_run`: at the build, `apply`, `preview` and `validate`, at
  `graph.kind`; nothing is stored. Step 16 deletes it.
In the units: `contracts/definition/tests.rs` (each shape, the unknown kind); `def/load/tests.rs` (`to_yaml`);
`def/export/tests.rs` (compile, export, compile, both kinds); `mgmt/change/tests` (the fold of a record);
the two schemas; the compiler, for `stepsBehind` left out. By reading,
`story_7_one_query_in_memory_in_a_graph_on_disk_is_refused` can pass after this step: try it. If it passes
for the reason that its name gives, take its `ignore` out. If not, leave it, and say in the report what it
showed. The other ignored stories of the logged graph stay ignored.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-14-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-14/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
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
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/m1_/)' --stress-count 20`.
  The two generated schemas: write them with `DRASI_UPDATE_SCHEMAS=1`, read the difference, and say in the report what changed in each.

## Report (final message, at most 30 lines)

The call site first: the YAML and the builder call as a host writes them, and what the host reads when it writes `kind: logged` today. What you built for each task, in one line each. For each place of the list "How a part of the whole definition travels": what you changed, and the test that would fail if the key were lost there. What `api_surface.py` counts before and after. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
