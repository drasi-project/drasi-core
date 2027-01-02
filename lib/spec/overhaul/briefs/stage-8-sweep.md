# Stage 8, step 3: the sweep before Gate A

STEP 8.3: a program that uses DrasiLib sees one API, each public name of it has a reason, and no name says what is gone.

It comes after all other steps of the stages 7 and 8, because it changes the files that they change. One engineer, **180
minutes**.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command goes through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one at a time. A fault beside your tasks is one line in
your report.

Written on 2027-01-01 by reading 52f48e2ce: nothing was built. So look for each place by its name, not by a line. A search
by name can miss a use, and the compiler has the last word. What turns out to be used stays, with one line in the report.

**Read first:** `plan.md`, 8.3, 7.6 and line 728; `lib/spec/rules/decisions.md`, line 108, the answers 5, 9 and 12;
`call-sites.md`, 3.2 and 3.3. `<files>/stage-8-sweep-public-names.tsv` has each public name of `drasi-lib` with what
happens to it and why.

## What is there

| The plan wants | Today |
|---|---|
| No unused code, and no allowance | True: `lib.rs` has `#![deny(unused)]`. One `#[allow(dead_code)]` is left outside tests: `PropertyTypeName` in `contracts/src/definition.rs`, of which only the JSON schema is used. It stays, with its reason. Six are in test code and stay. But the compiler says nothing of what a public name hides: tasks 2 to 4. |
| The list of 7.6 is empty | Two entries are left (task 3), and one is for stage 9: `components/plugin-sdk/src/lifecycle.rs`. |
| No word of the old design in a name | `graph-flow` and `graph-runner` have none. `lib` has 25 names (task 5). The older half of the contracts has about 100 names in 900 places, and they go with the plugins. |
| Each public name has a reason | 329 names. 206 have one, 45 wait for stage 9 and one for later. 51 go behind the interface, 23 close, 3 go. A program then sees 252. |

## Before the step: two lists that the primary makes

1. *The compiler, with the allowances lifted.* It must name one place, `PropertyTypeName`:

   ```sh
   cargo rustc --locked -p drasi-lib --lib --profile check --message-format=short -- \
     --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sort
   ```

   The same with `-p drasi-graph-flow`, with `-p drasi-graph-runner`, and with
   `-p drasi-contracts --features component-contract,schema,otel-context`.
2. *What nobody uses behind the names of the engine.* In a copy: `python3 <files>/stage-8-sweep-narrow.py <copy>` closes
   them (three files; its head says how to take it back). Then the same command for `drasi-lib`. Its answer is the work
   list of task 2, part 3.

## The tasks. After each one the build is whole

Tasks 1 and 2 are answers of the owner, so they go first.

### 1. `with_retry_limit` on the builder (15 minutes)

His answer 9: the setting is in the `instance` section, "with a builder call that overrides it for one process".

```rust
let core = DrasiLib::builder().with_definition_file("shop.yaml").with_retry_limit(0).build().await?;   // in this process the graph tries nothing again by itself
```

- It takes a `u32`; 0 is never. It wins over `instance.retryLimit`, and over the default without one.
- It is not stored, not exported and in no difference: the definition keeps its own number, and the next process without
  the call uses that one. `settings().retry_limit` shows the number in use, as its text says already.
- `lib/src/builder.rs`: a field `retry_limit: Option<u32>` beside `limits`, the method beside `with_graph_clock`, and in
  `runtime_settings`, where the limits are resolved, `self.retry_limit.or_else(..)` before the one of the definition.
- An isolation group runs in another process, so it keeps the number of the definition.
- The text of `RuntimeConfig::retry_limit` says "default 5", as its neighbours do. It links a constant that task 2 moves.
- One test, beside `p8_the_retry_limit_of_the_instance_is_used` and with its scripts:
  `p8_a_builder_call_overrides_the_retry_limit_for_this_process`. The definition says 2 and the call says 0: `orders` is
  built once, `settings()` says 0, `export_definition` still says 2, and no change is recorded. A second process on the
  same configuration store, without the call, builds it three times.

### 2. `drasi_lib::internals`: the graph under an instance is no API (75 minutes)

His answer 12: "B. It moves behind the same named interface as the graph-level calls. The tests, benches and two examples
turn the interface on in their build files. An application host sees one API." His answer 5: that interface is for
"DrasiLib's own hosts", and a program gets no `quiesce`.

**Part 1, the border.** `drasi_lib::graph` has 90 names of its own; the rest are types of the contract.

| | |
|---|---|
| 41 stay | 30 that a host meets in an answer of an agreed method or gives to one: `LifecycleState`, `DependencyWait`, `DesiredTopology` with its parts (`configuration()` answers with it), `ResourceHandle`, `ResourceSpecification`. 11 that the code of Drasi Server, the kit or the Host SDK takes: `GraphError` with its two variant types, `GraphEntityId`, `QueryStateStoreResource`, `ConfigurationResolver`, `ConfigurationValue`, `ImplementationIdentity` and others |
| 47 go to `internals` | 25 that tests name: `Graph`, `GraphControl`, `GraphSelection`, `GraphInspector` with its nine entity types, `ComponentHandle`, `ObservedComponent`, `DesiredMutation`, `TopologyBindings`, `DEFAULT_RETRY_LIMIT`, `emission_id` and others. 22 that these show: `GraphBuilder`, `GraphRun`, `GraphState`, `GraphSnapshot`, `ObservedGraph`, the reports |
| 1 closes | `ComponentIds`. So do the methods that nobody outside calls: `GraphControl::start_members`, four timeouts of `GraphBuilder` (activation, construction, resource construction, startup), `GraphSnapshot::{is_bootstrap_relationship, data_dependencies, data_dependents}`, `ObservedComponent::build_queued`, `DesiredTopology::build` |
| 1 goes | `RemovalPolicy` (part 3) |

Four others go there too: `DrasiLib::apply_operations` (the page sends it away), `management::isolation::{group_of,
applicable_directives}`, `management::ManagementStatus` and `observability::get_or_init_global_registry`.

**Part 2, the form.** One feature, one module, one sentence:

```rust
// lib/src/graph.rs: one list. Inside the crate the path stays `crate::graph::…`.
pub(crate) mod names_of_the_engine { pub use super::engine::{Graph, GraphBuilder, /* … */}; /* … */ }
pub(crate) use names_of_the_engine::*;

// lib/src/lib.rs
/// The graph under an instance, for DrasiLib's own hosts, tests and benches. A program uses [`DrasiLib`]; these names
/// change without notice.
#[cfg(feature = "internals")]
pub mod internals;
```

- `lib/Cargo.toml`: `internals = []` and `test-support = ["internals"]`. So no other build file changes now. At stage 9
  the instance host turns `internals` on: it calls `graph_control`, `start_requested` and `quiesce_components`.
- `graph_control` and `reconcile` move there, and `test_support` gives them on, so the 29 test files that call them stay as
  they are. `apply_operations(&core, …)` is a function there; three places in `lib/tests` call it (`support/mod.rs`,
  `management/opens.rs`, `management/isolated_scope.rs`).
- `#![warn(unreachable_pub)]` in `lib.rs` becomes `#![cfg_attr(feature = "internals", warn(unreachable_pub))]`. Without the
  feature nobody reaches these names. Every test build has the feature on, so the check stays.
- 20 test files take a name from the new path: in `lib/tests/graph/` `codec`, `component_identity`, `graph_codec`,
  `graph_entities`, `topology`; in `management/` `component_creation_identity`, `configuration_snapshot`,
  `host_components`, `instance`, `larger_graphs`, `managed_identity/updates`, `public_component_selectors`,
  `reconciliation_order`, `stores`, `unit_change`; and `lifecycle/runtime_lifecycle`, `observability/{observability_foundations,
  plugin_telemetry}`, `reconciliation/resource_dependencies`, `support/mod`. Only three of them build a `Graph` by hand.
- The text at the head of `graph.rs` (130 lines) is about the engine of before: "`Ready -> Starting -> Running -> Stopping ->
  Completed`", "high-watermarks", `GraphRun`. Write 15 lines for who reads it now: what a host finds in this module.

**Part 3, what nobody uses behind them.** Without the feature the compiler refuses what only tests call. Delete what only
its own test needs. What a test needs as a tool gets `#[cfg(any(test, feature = "internals"))]`. By reading:

- *Goes:* six kinds of `DesiredMutation` (`PutComponent`, `UpdateComponent`, `RemoveComponents`, `Bind`, `Unbind`,
  `RemoveResource`), with `RemovalPolicy`, `remove_components`, the sets `drain` and `explicit_binds`, and the two checks of a
  "handled drain": about 200 lines of `reconcile/preview.rs`. DrasiLib sends the whole topology. Nine tests and two helpers in
  six files make one: `reconcile/tests.rs`, `resources/tests.rs`, `engine/tests/connection_nodes.rs`, `graph/runtime/tests.rs`,
  `management/runtime/tests/recovery.rs`, `lib/tests/management/component_creation_identity.rs`. A test of the policy
  itself goes, with its line in `deleted-tests.tsv`. The others send `SetTopology` without the component.
- *Goes:* `GraphSelection::{Dependencies, Dependents}` (two tests), `GraphControl::set_lifecycle_policy`,
  `ComponentHandle::rename` (one unit test each).
- *Tools:* `ComponentHandle::wait_started`, `GraphControl::{component_handle_by_name, startup_report}`,
  `GraphBuilder::with_telemetry`, `GraphInspector::history`, `GraphTopology::dependents`; and for the instance host
  `start_requested` and `quiesce_components`.
- *For unit tests only, `#[cfg(test)]`:* `DesiredTopology::build` with `build_resolved`, and the methods of `GraphBuilder`
  that only these two call.

**Two picks of mine for the primary:** the name `internals`, and that `test-support` turns it on.

**Whole when** `cargo check --locked -p drasi-lib --lib` and `-p drasi-test-graph --lib` pass: both are without the feature.
No test build shows a mistake here.

### 3. The list of 7.6 gets empty (20 minutes)

- **`NewComponentDefinition`**, and all behind it. Each of the three makers of a `ConfigurationRequest` gives an empty list of
  `additions`, and no test gives one. So these go: the field, the enum, `management::ComponentDefinition`,
  `Basis::compile_additions` and the branch that calls it (`runtime/prepare.rs`): about 110 lines. The digest of a request
  stays, because an empty list was never written.
- **`ComponentUpdateDefinition`** has one variant. `AcceptedComponentUpdate::{current, proposed}` are a
  `ComponentSpecification`: 16 places in `updates.rs`, `journal.rs`, `runtime/driver.rs`, `runtime/update_planning.rs`,
  `management.rs`, and two in `journal/tests.rs`. Look first that no store of the build writes these records down: by
  reading, `accepted_updates` makes them from the recorded change.

All else in 7.6 is gone or true: the docs of `lib.rs` say that there is no history of events, and there is none.

### 4. Names that nobody takes (15 minutes)

- *Crate-private:* `ComponentNotFoundError`, `compile_with_ids`, `host_prefix`, `NoManagementResources`,
  `UnsupportedDesiredInstanceVersion`, `journal::{open_after, replaced_operations, replaced_at_the_end}`,
  `ComponentLogLayer`, `PLUGIN_LOG_TARGET`, `DEFAULT_CAPTURE_CAPACITY`, `DEFAULT_LOG_CHANNEL_CAPACITY`,
  `DEFAULT_MAX_LOGS_PER_COMPONENT`; the methods `HostFacts::with_child_instances`, `ProviderDescriptor::location_setting`,
  `ComponentLogRegistry::remove_component_by_key`, `LifecycleState::transition_allowed`.
- *Deleted:* the re-exports `profiling` and `schema::normalize_table_label` (its two tests move to `core-types`, where the
  function is and has none; they are nearly the same, so one is enough), and `Query::input_with`.
- *From the contract:* `graph.rs` gives on seven types that only tests take from there: `ChangeEvent`, `ContractError`,
  `ProcessingContext`, `QueryCodecError`, `RecordReference`, `UpdateSemantics`, `validate_connection`. The tests (seven files
  in `graph/`, `lifecycle/` and `queries/`) take them from `drasi_contracts`. The crate itself uses `ContractError` and
  `validate_connection`.

A link to a closed name in a public text becomes plain code.

### 5. The words (40 minutes)

**First repair the reader of `ci/check_code_names.py`: it does not see 171,945 of 2,152,970 identifiers, in 1,020 files.**
Its pattern for a raw string, `b?r(#*)"`, also begins inside each string that ends in `r`. After `"owner"` nothing is checked
until the next string. One pattern for all literals repairs it. I tried this one on the whole tree: the words of today find
nothing new.

```python
LITERAL = re.compile(r'''b?r(?P<h>#*)".*?"(?P=h)|"(?:[^"\\]|\\.)*"|'(?:\\.[^'\n]*|[^\\'\n])'|[A-Za-z_]\w*|.''', re.S)

def rust_without_strings(code):
    def blank(match):
        text = match.group(0)
        literal = re.match(r"""b?r#*"|"|'.""", text)
        return re.sub(r"[^\n]", " ", text) if literal else text
    return LITERAL.sub(blank, code)
```

One test in `ci/test_code_names.py`: `let a = "owner"; let sink = 1; let b = "x";` names `sink`.

**Then the list**, beside `TRANSITIONAL_PARTS`, for identifiers and file names:

```python
# Words of the design before the graph runner. The stages 1, 5 and 7 of the overhaul removed what they named.
REMOVED_PARTS = {"admission", "admissions", "assess", "assessment", "assessments", "backpressure", "checkpoint",
                 "checkpoints", "claim", "claims", "delivery", "deliveries", "fingerprint", "fingerprinted", "fingerprints",
                 "frontier", "frontiers", "ingress", "lane", "lanes", "outbox", "pipe", "pipes", "qos", "ranked",
                 "rebootstrap", "recovery", "relay", "relays", "transactional", "watermark", "watermarks"}
REMOVED_IN = ("lib/src/", "lib/tests/", "graph-flow/", "graph-runner/", "components/contracts/src/contract",
              "components/contracts/src/definition", "components/scripted/", "components/test-graph/")
# Until the plugins move (stages 10 and 11): types of the contract that they use.
REMOVED_UNTIL = {"PipeRequirements", "PipeCapability", "RankedEventOrder", "Backpressure", "DeliveryBatchIdentity",
                 "DeliveryScope", "Claim", "InstanceClaims", "claims", "Fingerprint", "fingerprint", "Relay"}
# Another sense: the standard library, the query engine, and the plain English of two stories.
REMOVED_ALLOWED = {"BrokenPipe", "RecoveryRequired", "recovery_required", "relay_the_pods",
                   "story_11_a_reaction_tries_its_delivery_again", "story_11_a_failed_delivery_is_in_the_log"}
# The tables of the removed keys.
REMOVED_IN_FILE = {("lib/src/management/removed.rs", "recovery"), ("lib/src/management/removed/tests.rs", "pipe")}
```

Two places are left out, each with its stage: `lib/tests/fixtures/query_semantics.rs` (not compiled) and
`lib/tests/handled-branch-ownership/`. Strings are not checked: they hold the keys that a definition must not have.

**What it then finds, 25 names.** Nine in `lib/src`:

| Name | Now |
|---|---|
| `PipeError`, `admission_failure_disposition` (`component/lifecycle.rs`) | go: only the older path of a plugin makes this error, and no component of the contract does. So do its cases in two unit tests |
| `assess_component_update`, its parameter `assess`, `assess_resource_updates`, the variable `assessment` | `plan_component_update`, `loses`, `plan_resource_updates`, `loses`: the answer is a `Loss` |
| `check_identity_admission` (`engine/identity.rs`) | `takes_an_outside_id` |
| `distinct_input_lanes` (`engine/validation.rs`) | `distinct_inputs` |
| `ranked` (`definition/export.rs`) | `in_order` |

Sixteen in tests, and the file `management/runtime/tests/recovery.rs`. Run the script for the list. A test with a new name
keeps its body; change the name where `deleted-tests.tsv` has it as a successor.

**Comments of `lib/src`.** Correct these, and search the words once more at the end:
`retried_by_reconciliation` ("a running reaction retrying a delivery does"); `skipped_inputs`; `RelationshipPolicy::initial_state`
("before live delivery"); `Graph` in `engine.rs` ("stream high-watermarks"); `validate_bootstrap_relationships` ("the lane to
each subscriber"); `observe_plugin` ("admission and publication"); "identity-admission policy" in `config/runtime.rs` and
`control.rs`; "admission permits" in `creation.rs` and `store.rs`; "checkpoint" in `store.rs` and twice in `worker.rs`;
"native" in `runtime/handle.rs`; "author-assessed" in `updates.rs`; `items.rs` ("another delivery or activation policy").

**Words that stay, because they mean something else now:**

| Word | In `lib/src` | What it says |
|---|---|---|
| publication | 220 | the state of the graph that readers see, given out in one piece |
| retire, retirement | 120 | the end of an object in the graph. What went is the directive `retire` of a request |
| replay | 30 | the same request a second time (`request_id`) |
| quarantine | 5 | a damaged object is kept apart until it is cleaned up |
| activation | 100 | a start |
| pipeline | 2 | the way from a push to a reaction, in the name of a series |
| producer, subscriber | 220 | the words of `docs/glossary.md` |

### 6. The end (15 minutes)

Bring `<files>/stage-8-sweep-public-names.tsv` to what is true, and give it back with the report: it is the part of the
gate report on public names. Then the checks below.

## When the time gets short

Leave first the comments of task 5, then task 4. The names of task 4 can have the reason "used inside" until the sweep of
stage 12. Tasks 1, 2, 3 and the list of task 5 belong before Gate A.

## What waits, and why that harms nobody

- **`ComponentConstruction::External`**, with `BindingToken`, `external_bindings` and the field `binding` of a recorded
  component: about 45 places in 24 files of `lib/src`. Nothing makes one since an object of the program has a type of its
  own (stage 6, step 11; `choices.md`, 579, point 5). 35 minutes, best before stage 9: a host that reads `configuration()` has
  an arm for it until then.
- **Fields that nobody reads:** `ObservedComponent::{skipped_inputs, read_epoch}`. `RelationshipPolicy::orphan_permitted` is
  true only in two tests, and 16 places read it. Both are inside the engine: stage 12.3.
- **45 names that only crates out of the build take**, 36 of them types of the contract under `drasi_lib::graph`: stage 9 writes
  these crates anew. To close them now only makes that work longer.
- **The older half of `drasi-contracts`**: the plugins of the build use it (stages 10 and 11). 18 items there that nobody names
  at all go with their types, for example eight methods of `OutputReaders` and `WeakOutputPortReaders`, `MAX_STATE_BYTES`,
  `MAX_CONTROL_JSON_DEPTH`, `spawn_owned_component_blocking_worker`.
- **`observability/worker.rs`**: only tests open it. It is decided when the plugins move (`stage-8-step-6-last.md`).
- **Twelve names for the author of a configuration store** (`StoredConfiguration`, `management::journal::…`): stage 10, with redb.
- Step 20 of stage 7 takes `ResourcePurpose::{Checkpoint, Outbox}` and the in-memory writers that two tests name.

## Not in this step

No key of a definition and no method of the page changes, but for the new call. `lib/AGENTS.md` (8.4) is the primary's; it
names `GraphControl` and `GraphBuilder` in five places. The Host SDK, the instance host, `lib-integration-tests` and the
examples are not built and follow at their stage. `xtask` names `GraphControl` only in the strings of a report.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `no-feature` | `cargo check --locked -p drasi-lib --lib`, then `-p drasi-test-graph --lib` | no warning |
| `clippy` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-core-types --all-targets -- -D warnings` | no warning |
| `tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-core-types --no-fail-fast`, and `cargo test --doc --locked -p drasi-lib` | all pass |
| `all-crates` | `cargo check --locked --workspace --all-targets`, once | no error |
| `names` | `python3 -B -m unittest discover -s ci -p test_code_names.py`, and `python3 ci/check_code_names.py` | pass, nothing found |
| `surface` | `python3 lib/spec/overhaul/api_surface.py` | only `add_plugins` differs, once the page has the new call |
| `conformance` | `python3 lib/spec/conformance.py` | 0 known differences, 0 not allowed |

The new test passes 50 times with 16 at once (`repeat.py`). The report: the lines that went, for each task; the tests that
went or got a new name; the public names before and after; and one line for each thing that you found and left.

## For the primary: documents, no code (10 minutes)

The page needs the call of task 1 in the same commit, or `api_surface.py` names one more difference.

| Place at 52f48e2ce | What it says | What is true |
|---|---|---|
| `call-sites.md`, 3.3, "What the host gives" | | add `with_retry_limit`, with one line: it overrides `instance.retryLimit` for one process, and is not stored |
| `call-sites.md` 1245 | what a restart does with a switch is question 3 | Built as rule A13 says (d1a7551aa): after a restart the switch is as the user left it. That is answer A of question 3, and the question stays for his yes |
| `call-sites.md` 1385 | "Proposed, and not built yet" | The series are built. Of step 8.6 only `trace` and `spans` were not when this was written |
| `call-sites.md`, 4.2 | an instance refuses `kind: logged` | Done with 52f48e2ce. A copy from before it still has the sentence |
| `call-sites.md` 2432 and 2433 | "The code does B today", "as the code does today" | The code does A: a start before `core.start()` answers `Started::InstanceNotRunning` |
| `choices.md` 275 | `apply_operations` stays until stage 9 | It is in `internals` (task 2) |
| `choices.md` 314 | a stop of a Stopped component is refused | It succeeds and calls no hook (decision 107; `p9_a_stop_of_a_stopped_component_succeeds`) |
| `choices.md` 339 | a second stop of a Blocked component is refused | It succeeds (`p9_a_second_stop_of_a_blocked_component_succeeds`) |
| `choices.md` 367 | the four keys say "take it out" until a logged graph can be declared | They name `graph: { kind: logged, … }` now (`WHOLE_GRAPH` in `definition/removed.rs`) |
| `plan.md` 728, point 1, and 7.6 | `Graph` is still public; the list | Done with tasks 2 and 3 |
