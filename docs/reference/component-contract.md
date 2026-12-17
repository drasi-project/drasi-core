# In-process component contract

An in-process component is a Rust object that implements
`drasi_lib::graph::Component` and one role trait. A program adds one already
constructed (`DrasiLib::add_component`, or a `ComponentBatch`), or registers a
`ComponentFactory` that DrasiLib calls to build it from stored configuration.
DrasiLib's own components implement the same traits: the
[application components](application-components.md), the
[transaction model](transaction-model.md), the
[middleware model](middleware-model.md) and the
[source time merge](time-merge.md). A plugin implements the plugin SDK's
traits instead ([SDK traits by role](plugin-interface.md#sdk-traits-by-role)),
and the Host adapts them to these. The traits and types on this page are in
`drasi_lib::graph`; the macro is `drasi_lib::passive_component_lifecycle!`.

The developer guide teaches the roles in
[Use component roles deliberately](../../lib/docs/developer-guide/README.md#use-component-roles-deliberately),
the lifecycle in
[Own the runtime lifecycle](../../lib/docs/developer-guide/README.md#7-own-the-runtime-lifecycle)
and factories in
[Implement a component factory](../../lib/docs/developer-guide/README.md#implement-a-component-factory).

## Contents

- [Roles](#roles)
- [`Component`](#component)
- [Role traits](#role-traits)
- [Management and observers](#management-and-observers)
- [Factories](#factories)
- [Specifications and contexts](#specifications-and-contexts)

## Roles

| Role | Traits | Ports | Wrapped as |
|---|---|---|---|
| Source | `Component` + `Source` | Outputs only | `ConstructedComponent::source` |
| Continuous model | `Component` + `ContinuousModel` | Inputs and outputs | `ConstructedComponent::continuous_model` |
| Reaction | `Component` + `Reaction` | Inputs only | `ConstructedComponent::reaction` |
| Service | `Component` + `Service` | None | `ConstructedComponent::service` |
| Bootstrap provider | `Component` + `BootstrapProvider`, which has no methods | Bootstrap outputs only; requests arrive as control notifications | `ConstructedComponent::bootstrap_provider` |

A component the program constructs carries the UUID it was given, so adding
it requires an instance built with `with_allow_external_component_ids(true)`.
It reports its own claims (`Component::claims`), which the graph matches when
it binds the component's connections and resources. A component a factory
builds must report exactly the claims and relational facts its factory
declared, or its creation fails ("instance description differs from its
factory's declaration").

## `Component`

The graph owns the object, serializes every mutable call, and calls the
processing methods only between a successful `start` and `stop`. The hooks
are `async` (`#[async_trait]`).

| Method | Required | Default, or what it does |
|---|---|---|
| `descriptor` | Yes | The instance's ID, role and ports; unchanged for the object's life |
| `description` | Yes | Its relational facts (`ComponentDescription`): bootstrap pairing, element identity, relays, `onPermanentFailure`, the labels it reads (`with_bootstrap_labels`) and the rest; `ComponentDescription::undeclared()` declares none and stalls on a permanent failure |
| `initialize`, `start`, `pause`, `resume`, `stop`, `dispose` | Yes | The six lifecycle hooks. `passive_component_lifecycle!()` implements all six as successful no-ops, and `passive_component_lifecycle!(initialize, pause, resume, dispose)` only those listed. A component that cannot pause returns `unsupported(…)` from `pause`; it never succeeds as a no-op |
| `claims` | No | Nothing: a capability that is not claimed is not provided |
| `recovery_contract` | No | `ComponentRecovery::default()`: unknown, which is no recovery guarantee |
| `configuration` | No | Fails: "component … does not expose its configuration; retain its external binding" |
| `query_api`, `source_schema_reader`, `control_handler` | No | `None` |
| `output_readers` | No | No snapshot, replay or follow readers registered |
| `binds_inputs`, `bind_inputs` | No | `false`, and `bind_inputs` succeeds. With `true`, `bind_inputs` receives the resolved incoming bindings before every start and processing operation, and again after a live rebind. A factory-built component reads `ConstructionContext::input_bindings` instead |
| `bind_control`, `bind_bootstrap` | No | Ignore the generation's control sender and bootstrap pipe ends |
| `worker_failures` | No | `None`: a failure of work the activation owns outside its operations shows only through an operation |
| `requires_readiness_confirmation` | No | `false`; with `true` the component reports `control.ready()` itself |
| `management`, `management_mut` | No | `None`: no live update at a Pause or Stop boundary. A replacement needs neither |

## Role traits

| Trait | Required | Optional, and its default |
|---|---|---|
| `Source` | `next` (`None` means permanently exhausted, never idle) | `admission`: `None` (with a `SourceAdmission`, the graph drives the admission journal instead of `next`); `recovery_progress`: `None`; `recovery_reader`: derived from `recovery_progress` |
| `ContinuousModel` | `transform` | `bind_output_destinations`: refuses any receipt-tracked destination ("this continuous model does not support durable output destination tracking"); `delivery_completed`: succeeds; `has_pending_emissions`: `false`; `continue_transform`, `on_wakeup`: fail; `wakeup_source`: `None` |
| `Reaction` | `completion` (fixed for the instance: a reaction that only enqueues work declares `Accepted`), `handle` | `batching`: `None`, one input at a time; `handle_batch`: fails; `observer_delivery`: `None`, so every delivery is an obligation a stop drains; `observes_handled_branch_latency`: `true`; `snapshot_reader`: `None` |
| `Service` | `run`, until completion or the graph's cancellation | — |
| `BootstrapProvider` | — | — |

The graph does not call `Reaction::snapshot_reader`. An in-process reaction
with a snapshot input reads its starting state from its bootstrap input,
which `bind_bootstrap` gives it, as `ApplicationReaction` does.

## Management and observers

| Trait | Required | Optional, and its default |
|---|---|---|
| `ComponentManagement` | `apply(&ApplyContext, ComponentUpdateContext)`, at the boundary the graph established | `assess`: `Ok(None)`, which keeps the plan the fingerprints give (an assessment may only lower its boundary within the change's class); `live_assessor`: `None`, so a running object cannot be asked |
| `LiveAssessor` | `assess`, giving `LiveAnswer::Assessed(Option<Assessment>)`, or `LiveAnswer::Unavailable` when the object is busy | — |
| `WorkerFailures` | `wait`: completes with the failure of the current activation's owned work, and stays pending while it is healthy | — |
| `ObserverDelivery` | `release_observers`, `reclaim_observers` | `stalled`: `false`; `bind_wake`: ignores the wake-up |

A change planned while the object cannot be asked takes the cheapest boundary
its kind declares (`ComponentFactory::live_update_modes`), and the object
checks it when the update is applied
([fingerprints](capabilities.md#fingerprints-and-change-marks)).

## Factories

A `ComponentFactory` describes and builds the components of one kind.
Register it with `DrasiLibBuilder::with_component_factories` (a
`FactoryRegistry`) or `DrasiLib::register_component_factory`. `create` builds
the object and must not start processing.

| Method | Required | Default, or what it does |
|---|---|---|
| `descriptor` | Yes | The `FactoryDescriptor` |
| `declare(&DeclareContext)` | Yes | The `InstanceDeclaration` of the instance it would build: claims within `kind_capabilities`, relational facts and, when the kind computes them, fingerprints. Pure: no construction, I/O or resources. An error carrying a `ConfigurationRefusal` refuses the setting it names; any other error refuses the configuration as a whole |
| `validate(&ComponentSpecification)` | Yes | Pure checks after the schema and dependency checks |
| `create(ConstructionContext)` | Yes | A `ConstructedComponent`, or a `ComponentCreationError` |
| `kind_capabilities` | No | Empty lists ([a kind's four lists](capabilities.md#a-kinds-four-lists)) |
| `configuration_json_schema` | No | The descriptor's configuration schema as JSON Schema |
| `specification_from_config` | No | Fails: "factory '…' does not support configuration-only descriptions; use an explicit component specification" |
| `supports_state_reconstruction` | No | `false`: a state change is a Reset, never a Rebootstrap |
| `live_update_modes` | No | None |
| `validate_update_plan` | No | A Reset needs Recreate of the same implementation; a Rebootstrap also needs `supports_state_reconstruction` and an unchanged descriptor, role, completion and dependencies |
| `binds_inputs` | No | `false`. With `true`, creation waits for every incoming output's stream, and the component is rebuilt when its bindings change |
| `validate_resources`, `validate_scope` | No | `validate` |
| `dependency_slots` | No | The descriptor's dependencies |
| `primary_ports` | No | None designated: a shorthand endpoint resolves only a direction's single port |
| `port_formats`, `record_namespace`, `owned_state`, `query_authoring` | No | `None` |
| `query_read_ports`, `record_schemas` | No | Empty |
| `transactional_step` | No | `false`: the kind cannot be a step of a `drasi.continuous-model/transaction` |
| `pairs_with_source` | No | `false`; `true` for a bootstrap provider factory paired with the source it serves |

## Specifications and contexts

| Type | Holds |
|---|---|
| `FactoryDescriptor` | `implementation` (kind and version), `role`, `configuration_version`, `configuration` (`ConfigurationSchema`) and `dependencies` (slot → `ResourceRequirement`: `purpose`, `minimum`, `maximum`, `concrete_type`; `ResourceRequirement::exactly_one::<T>(purpose)`) |
| `ComponentSpecification` | What DrasiLib stores: `descriptor`, `role`, `completion` (a reaction's), `implementation`, `configuration_version`, `configuration` (values and unresolved references) and `dependencies` (slot → resource IDs) |
| `DeclareContext` | What `declare` sees: `specification`, `component_name` (when known), `configuration` (resolved at the check, with secrets as placeholders), `unresolved` (the placeholders' JSON pointers), `inputs` (the declared incoming bindings) and `bound` (what each bound slot's resources provide; `bound_persistence(slot)`) |
| `ConstructionContext` | What `create` gets: `instance_id`, `graph_id`, `component_id`, `generation` and `specification`; `component_name()`, `configuration()` (the resolved values), `resources::<T>(slot)`, `bound_claims()`, `declare(factory)`, `input_bindings()` (for a factory that binds inputs), `bootstrap_producers()`, `has_data_inputs()`, `is_replacement()`, `update_directive()`, `output_catalogue()`, `telemetry()`, `plugin_metrics(kind)`, `component_logging()` and `component_log_binding()` |
| `ComponentUpdateContext` | An accepted update: `operation_id` (stable across retries and recovery), `plan`, the `current` specification and the `proposed` `ConstructionContext` |
| `ComponentCreationError` | `retryable(error)`, a creation the graph retries, or `terminal(error)` |
