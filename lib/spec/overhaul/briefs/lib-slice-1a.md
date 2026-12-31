# Slice 1a of the wiring: DrasiLib takes a component type of the contract and runs its hooks

The study is `.overhaul/surveys/controller-wiring.md` (read sections 1, 2, 5, 6 and 9; its line numbers are of
before step 5.0b, so find each place again). This slice needs NO runner: `drasi-graph-runner` is being repaired
and `drasi-lib` must not depend on it yet. Slice 1b brings the runner and the data.

## What a host can do after this slice (the call site; public API only)

```rust
let scripts = Scripts::new();                       // of drasi-scripted-components
let core = DrasiLib::builder()
    .with_id(scripts.instance().as_str())
    .with_component::<ScriptedSource>()            // NEW: a type of the contract, by its Rust type
    .with_component::<ScriptedModel>()
    .with_component::<ScriptedReaction>()
    .with_definition_yaml(DEFINITION)               // orders -> big-orders -> email, today's written form
    .build().await?;
core.start().await?;                                // the three are Running; their hooks were called in the model's order
core.stop().await?;
core.shutdown().await.result?;
```

(The names of the scripted types and of `Scripts` are as `components/scripted` has them; read the crate.)
`with_component::<C>()` is the ONE way to give DrasiLib a component type of the contract. It returns the builder;
a type that cannot be made (`ComponentType::of::<C>()` fails) or a kind registered twice is reported by `build()`
with the kind in the text, as the builder reports its other faults.

## Decided (choices.md, choice 27; do not reopen)

1. The slot holds the contract's object directly, in ONE new variant:
   `NodeObject::Component { descriptor: ComponentDescriptor, object: Option<ComponentObject> }`.
   `object` is `None` only while the runner has it (never in this slice). The five old variants stay untouched.
2. `ComponentTypeFactory` in a new file `lib/src/graph/component_type.rs`: `impl ComponentFactory` over a
   `ComponentType`, so that the compiler, the planner and the registry need no change. It is for a time only
   (it goes when the registry holds types); say so in its documentation. What it fills is the table in section 2
   of the study: descriptor (kind, role, version "1"), the configuration schema made from `settings_schema()`,
   `configuration_json_schema`, the ports from `ports(&settings)`, `declare` (`InstanceDeclaration::undeclared()`
   with the claim `StartingState` on each OUT port that gives state), `create` = `build(&settings, &Build)`.
3. No adapter: no object of the contract is wrapped in an old role trait, and no old plugin runs through this path.
4. The six hooks of the contract's object are called by the controller where it calls the old hooks today
   (section 5 of the study): `initialize()`, `start()`, `pause()`, `resume()`, `stop(mode)`,
   `dispose(Data::Keep | Data::Erase)` (`StateIntent::Preserve` is Keep, `Erase` is Erase; the reason and the
   attempts stay inside the graph). The deadlines stay outside the hook, as today; a hook that is too slow is
   dropped at its deadline. `settings_changed` is NOT in this slice (an update of a component of the new form is
   planned as today's fallback does it: a new object); it comes with slice 3.
5. The side of the graph. `Build::new` needs a `GraphSide`, which the runner will give in slice 1b. Add the field
   of `ConstructionContext` that carries it now. In this slice the controller fills it with a still side: a small
   private `impl GraphSide` in `lib/src/graph/component_type.rs` whose data calls fail with a clear error
   ("the graph has no data path yet") and whose reads are empty. Mark it `// STILL GRAPH: goes in slice 1b`, as
   step 5.0a marked its places. It is not public and nothing else uses it.
6. The work of a running component (`run`, `step`) is NOT called in this slice. A component of the new form that
   is Running does nothing until it is stopped, as the still graph does for the old forms since 5.0a.
7. Secrets in the settings of a new type, the index store, identity, `ports.inputs()`: not in this slice
   (slices 4 and 5). A definition that gives a secret reference to a component of the new form is refused with a
   clear error for now, not half-handled.
8. The model is the rule (`lib/spec/component_state.qnt`, rules P of `lib/spec/rules/computation-graph.md`):
   the states and the order of the hooks do not change. If the new form cannot follow a rule without a change of
   the model, stop and report; change no model, no rules page and no `lifecycle_differences.tsv`.

## Tests (new module `lib/tests/management/new_data_path.rs`, through DrasiLib's public API only)

Name each test after its rule where one fits (`p…_`, `u…_`), so that `rule_tests.py` counts it.
- A definition with the three scripted kinds of the contract is accepted, and the three components are in the graph.
- A wrong setting of `orders` is refused before anything is built, with its place in the definition in the answer.
- A kind that is not registered is refused as today. A kind registered twice is refused by `build()`.
- After `start()`: each component is Running, and its recorded hooks are `initialize`, `start`, in that order, once.
- After `stop()`: `stop` once each. After a second `start()`: `start` again on the SAME object (no second
  `initialize`). After `shutdown()`: `dispose` with Keep.
- A component removed by a definition: `stop`, then `dispose` with Erase.
- A scripted `initialize` that fails: the component is CreationFailed with the cause in what needs fixing; the
  others run. A scripted `start` that fails: Failed, after `stop` was called (a failure of a started component
  goes through Stopping).
- The instance id that a component's `Build` has is the id given with `with_id`.
- The conformance record: run this module with `DRASI_LIFECYCLE_TRANSITIONS` set and
  `python3 lib/spec/conformance.py` on it, if that is how today's tests feed it (read `lib/spec/README.md`);
  every state change of the new form must be in the model's table. Report the summary line.

## Files

Yours: new `lib/src/graph/component_type.rs`; `lib/src/builder.rs` and what `with_component` needs behind it;
`lib/src/graph/engine/node.rs`; the hook calls in `lib/src/graph/engine/controller/launch.rs` (and the few places
that match on the object); `lib/src/graph/engine/specification.rs` (the field for the side); `lib/Cargo.toml`
(feature `component-contract` on `drasi-contracts`; dev-dependency `drasi-scripted-components`; NOT the runner);
`Cargo.lock` only through cargo; new `lib/tests/management/new_data_path.rs` and its line in
`lib/tests/management/main.rs`; `lib/AGENTS.md` and the root `AGENTS.md` where a line becomes untrue (the root
file still says of the contract that nothing uses it yet: make it true).
Not yours: `components/` (another engineer changes the contract and the scripted components now, additions
only; if a build breaks there for more than a few minutes, message `main`), `graph-runner/`, `graph-flow/`,
`core/`, `lib/spec/` except nothing, human documents (`lib/docs/`, `docs/`, READMEs).

## Three more things, from the step before yours (5.0b, which freed the tests; `drasi-lib` had 1,610 tests passing, 8 skipped)

- The documentation example of the builder (`lib/src/builder.rs`, near `with_component_factories`) uses the Host SDK
  and the query plugin, which are out of the build, so the doc tests of `drasi-lib` fail. Replace it by the call site
  of this slice (`with_component::<C>()` and a definition), as a doc test that compiles.
- `lib/src/test_support/reconciliation/checks.rs` still has the rules `StartAfterBinds` and `ReadersStartFirst`.
  They are order rules of the old data path and are not in the models (`choices.md`, choice 21), and the kept test
  `the_catalogue_on_a_running_instance` can fail by chance because of them. Take both rules out of the checks, with
  what only they use.
- The contract changed an hour ago (step 5.1f): a secret setting is the type `Secret`, the kit has `start`, `stop`
  and `change_settings`, `Need::SecretStore` is gone. Read the live code, not older notes.
