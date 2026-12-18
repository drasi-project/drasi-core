# Graph definition format

A **graph definition** is one YAML document that describes a whole DrasiLib
graph: its components, what each reads, where each keeps its state, and the
instance's settings. DrasiLib compiles it into stored configuration, derives
every ID, port, stream, connection and resource entry from the registered
factories, and exports the stored configuration as a definition again.

This page lists every section and field, its type, default and where it
applies, and what DrasiLib refuses. The developer guide teaches the format in
[Describe the application as a graph definition](../../lib/docs/developer-guide/README.md#describe-the-application-as-a-graph-definition)
and [Change a running application](../../lib/docs/developer-guide/README.md#18-change-a-running-application).

| Item | Where |
|---|---|
| Rust types | `drasi_contracts::definition` (re-exported as `drasi_lib::definition`): `GraphDefinition`, `ComponentEntry`, `InputSettings`, `PipeEntry`, `PolicyEntry` and the rest |
| JSON Schema of the format | [`components/contracts/schemas/graph-definition.schema.json`](../../components/contracts/schemas/graph-definition.schema.json) (`graph_definition_schema()`); a test keeps it equal to the types |
| Schema for one host, with each registered kind's `config` | `drasi_lib::definition::definition_schema(factories, providers)` |
| Load and write YAML | `GraphDefinitionExt::from_yaml`, `from_path`, `to_yaml` |
| Compile, export, normal form | `drasi_lib::definition::{compile, export, normalize}`; `DrasiLib::apply_definition`, `preview_definition`, `export_definition` |
| Every refusal and its fix | [Errors and refusals](errors.md#graph-definition-refusals) |

## Contents

- [Layout](#layout)
- [Names, kinds and versions](#names-kinds-and-versions)
- [Component fields](#component-fields)
- [Inputs](#inputs)
- [Pipes](#pipes)
- [Connection policy](#connection-policy)
- [Bootstrap](#bootstrap)
- [Admission](#admission)
- [Delivery, snapshots and recovery](#delivery-snapshots-and-recovery)
- [Stores, secret stores and identity providers](#stores-secret-stores-and-identity-providers)
- [Instance settings](#instance-settings)
- [Defaults](#defaults)
- [Isolation groups](#isolation-groups)
- [Values and references](#values-and-references)
- [Parameters](#parameters)
- [Plugin settings](#plugin-settings)
- [Application components](#application-components)
- [Applying a definition](#applying-a-definition)
- [Directives](#directives)
- [Normal form and export](#normal-form-and-export)
- [Complete example](#complete-example)

## Layout

```yaml
version: 1               # required; the format version
parameters: {}           # the parameters ${param:NAME} refers to
instance: {}             # instance settings
defaults: {}             # graph-wide defaults
isolation: {}            # settings of isolation groups
stateStores: {}          # named state stores
secretStores: {}         # named secret stores
identityProviders: {}    # named identity providers
sources: {}              # role sections: maps keyed by component name
bootstrapProviders: {}
continuousModels: {}     # Continuous Queries included
reactions: {}
services: {}
```

- `version` is required and is `1` (`GRAPH_DEFINITION_VERSION`). Another
  value is refused: "unsupported format version …; this release reads
  version 1".
- Every section is optional. Field names are lowerCamelCase at every level.
- An unknown key is refused at the key itself, at every level except inside a
  `config` block, which the plugin's own schema validates.
- A component's section is its role. The role in its kind, and the role its
  factory is registered with, must be the section's; a mismatch is refused
  at `kind`: "kind `…` is a … kind; declare it under `…`".
- YAML anchors and aliases are accepted and expanded. They are not kept.
- A load reports every problem it finds, each at its place in the document,
  for example `continuousModels.late-orders.config.query` or
  `reactions.notify.inputs[1].as`. A refusal by one of the compatibility
  rules names the rule in brackets, such as `[R3]` or `[M1.h]`; the rules
  are listed in [Errors and refusals](errors.md#compatibility-rules).

## Names, kinds and versions

| Item | Rule | Refused with |
|---|---|---|
| Component name (the map key) | Non-empty, no whitespace or control characters. Unique across all five role sections | "invalid component name", "component `…` is also declared under …" |
| State store, secret store and identity provider name | As a component name, and no `/`. Unique across the three resource sections. `memory` is reserved | "a store, secret store or identity provider name contains no `/`", "`memory` is reserved" |
| Host-reserved names | When the program declares a host with `DrasiLibBuilder::with_host_owner`, names that begin with `<owner>.` belong to that host | "names beginning with `<owner>.` are reserved for the components host `<owner>` adds" |
| `kind` | A registered factory kind, written `<publisher>.<role>/<name>` and matched exactly; or `drasi.<role>/application` (the program supplies the component, see [Application components](#application-components)). There are no aliases | "kind `…` is not written <publisher>.<role>/<name>, such as drasi.source/postgres-changes"; "kind `…` is not registered"; for a kind DrasiLib generates (`drasi.source/query-scheduled`): "kind `…` is internal" |
| `version` | The factory's implementation version. Optional when the host registers one version of the kind; required when it registers several | "kind `…` has several registered versions (…); write `version`" (at `kind`), "kind `…` has no registered version `…`; registered: …" |

Factory kinds have the form `<publisher>.<role>/<name>`; see the
[identifier grammar](../identifiers.md#factory-kinds). The kinds each plugin
registers are in [`components/PLUGINS.md`](../../components/PLUGINS.md).

## Component fields

Each entry of `sources`, `bootstrapProviders`, `continuousModels`,
`reactions` and `services` is a `ComponentEntry`.

| Field | Type | Applies to | Default |
|---|---|---|---|
| `kind` | string | all; required | |
| `version` | string | plugin components | the single registered version |
| `id` | UUID | all | assigned by DrasiLib: random, or predictable with [`with_predictable_component_ids`](settings.md#builder-settings) |
| `description` | string | all | none |
| `config` | map | plugin components | `{}` |
| `inputs` | list | components with input ports | none |
| `controlInputs` | list of names | all | none |
| `bootstrap` | `inputs`, `none` or `{provider, pipe}` | components with a bootstrap input port | `inputs` |
| `stateStore` | store name | components that keep state | `defaults.stateStore`, else `memory`; for a source with `admission`, its journal's store; for an application component without `delivery`, no store |
| `publication` | `atomic` or `nonAtomic` | components with indexed processing | `atomic` |
| `identity` | identity provider name, or `none` | components that take credentials | `defaults.identity`, else none |
| `admission` | map | sources that admit outside writes | none |
| `delivery` | `{maxStreams, receiptsPerStream}` | reactions with delivery tracking | none; required when the kind tracks delivery |
| `snapshots` | `{outputs, maxReaders, timeoutMs}` | components that read current output | `defaults.snapshots`; `outputs` defaults to the inputs |
| `recovery` | `{failureScope, guarantees}` | components with inputs | none |
| `autoStart` | boolean | all | `defaults.autoStart`, else `true` |
| `inputMerge` | `arrival` or `eventTime` | components with inputs | `arrival` |
| `streams` | map of output port to stream name | components with output ports | `<component id>/<port>` |
| `completion` | `accepted` or `handled` | `application` reactions | required there |
| `waitForSubscribers` | boolean | components with output ports | `false` |
| `isolation` | isolation group name | plugin components | the instance itself |

What each field means, and what is refused:

- **`id`.** The component's UUID, which selects its stored data. An ID the
  instance does not already have needs `instance.allowExternalComponentIds`:
  "the instance has no component …; a new component with a chosen ID needs
  instance.allowExternalComponentIds". Writing an `id` is how a rename keeps
  a component's identity (see [Applying a definition](#applying-a-definition)).
- **`config`.** The plugin's own settings, validated by the schema it
  publishes; see [Plugin settings](#plugin-settings). Refused on an
  `application` component.
- **`controlInputs`.** Components that may send this one control
  notifications, by name. Each must be declared in the definition; a
  component cannot be its own control input.
- **`stateStore`.** The store the component's state is kept in. Refused on a
  kind that keeps no state ("kind `…` keeps no state"). A source with
  `admission` and no `stateStore` keeps its own state in its journal's store.
  A component on a store that provides `persistence` requires stable
  component IDs; see [Capabilities](capabilities.md#scope-requirements).
- **`publication`.** Whether output is published in the same commit as the
  component's state. DrasiLib passes it to the plugin as the derived
  `publication` setting and to the component's processing entry. Refused on
  a kind without indexed processing and on an `application` component.
  `nonAtomic` conflicts with `recovery` guarantees that need an atomic
  commit.
- **`identity`.** Names the identity provider that supplies the component's
  credentials. `none` opts out of `defaults.identity`. Refused on a kind that
  takes no credentials. A kind that requires credentials and gets none is
  refused: "kind `…` requires `identity` [M1.l]; name an identity provider in
  `identity` or `defaults.identity`".
- **`autoStart`.** Whether the component starts with the instance.
- **`inputMerge`.** `arrival` takes events in the order they arrive.
  `eventTime` takes, among the inputs with an event ready, the earliest
  event time; it never waits for an input that has nothing ready and never
  reorders within one input. For ordering within a time window, read a
  [source time merge](time-merge.md) instead.
- **`streams`.** Fixes the stream name of an output port. A port that is not
  a data output port of the kind is refused.
- **`completion`.** When an `application` reaction completes an input:
  `accepted` (when it takes it) or `handled` (when it has handled it).
  Required on an application reaction and refused elsewhere; a plugin
  reaction declares its own.
- **`waitForSubscribers`.** Before the component starts, it waits until
  every component it connects to is ready; a component with no subscriber
  does not start. Refused on a component without output ports.
- **`isolation`.** Runs the component in a child DrasiLib instance in its own
  process, shared by every component of the same group; see
  [Isolation groups](#isolation-groups).

A field that does not apply to a component is refused at the field, naming
the reason, for example `delivery`: "kind `drasi.reaction/log` has no
delivery tracking", `snapshots`: "kind `…` reads no current output".

The kind's factory may also declare dependency slots the definition binds:
DrasiLib generates the resource entry of each from the fields above (the
component's store, journal, delivery tracking, identity provider, snapshot
readers). A kind with a slot no definition can bind is refused at `kind`;
such a factory is used through the low-level API.

## Inputs

`inputs` is an ordered list; the order is the inputs' rank. An entry is one
of:

| Form | Meaning |
|---|---|
| `name` | The producer's primary output port into this component's primary input port |
| `name.port` | A named output port of the producer. `a.b` means component `a.b` when one is declared, otherwise port `b` of `a` |
| map | The form below |

```yaml
inputs:
  - from: orders          # producer name; required
    port: out             # producer output port; default its primary
    toPort: in            # this component's input port; default its primary
    as: big-orders        # this input's label
    initialState: false   # overrides the component's `bootstrap` for this input
    pipe: {capacity: 64}  # how the connection delivers (Pipes)
    config: {nodes: [Order]}   # the subscriber plugin's settings for this input
    policy: {propagateFailure: true}   # Connection policy
```

| Field | Type | Default | Notes |
|---|---|---|---|
| `from` | name | required | A component of the same definition. In a merge, also one the instance has. A reaction, service or bootstrap provider cannot be a producer |
| `port` | port | the producer's primary data output | "`…` (kind `…`) has no data output port `…`"; a producer with no primary port needs `port` |
| `toPort` | port | this component's primary input | "kind `…` has no data input port `…`" |
| `as` | string | the producer's name, or `name.port` for a non-primary port | Labels are unique within a component. Refused for a kind that takes no input labels |
| `initialState` | boolean | from `bootstrap`: `true` for `inputs`, `false` for `none` | `true` requires the producer's output to give starting state. Refused with a bootstrap provider |
| `pipe` | map | a `bounded` pipe of `defaults.pipeCapacity` | See [Pipes](#pipes) |
| `config` | map | none | Passed unchanged into the matching item of the plugin's derived `inputs` setting. Refused for a kind with no derived `inputs` setting. `component` and `port` inside it are derived and refused. For the query: `nodes`, `relations`, `pipeline` |
| `policy` | map | the defaults of [Connection policy](#connection-policy) | |

Also refused: two entries with the same producer port into the same input
port; inputs on a component with no input port.

**Labels.** A plugin that treats its inputs differently declares the derived
`inputLabels` setting, and its per-input settings (for example a reaction's
`routes`) are keyed by label. A key that selects no input, by the full label
or its last dotted segment, is refused at the key: "`…` selects no input of
`…`". The guide uses labels in
[Send changes to a webhook](../../lib/docs/developer-guide/README.md#send-changes-to-a-webhook).

## Pipes

`pipe` says how one connection delivers. `kind` defaults to `bounded`; each
kind takes only its own settings, and another is refused: "`…` does not
apply to a … pipe". Settings outside `kind` and `stateStore` may take a
[reference](#values-and-references).

| Setting | `bounded` | `broadcast` | `retained` | `qos` | Default |
|---|---|---|---|---|---|
| `capacity` | yes | yes | required | required | `defaults.pipeCapacity` (32) for `bounded` and `broadcast`; at least 1 |
| `maxBytes` | yes | | | | none: bounded by count only |
| `lagPolicy` | | yes | | | `report` |
| `stateStore` | | | required | required | |
| `retention` | | | yes | yes | `backpressure` |
| `gapPolicy` | | | yes | yes | `strict` |
| `maxEntryBytes` | | | | yes | 67108864 (64 MiB) |
| `subscriber` | | | | yes | the subscriber's component ID |
| `start` | | | | yes | `earliest` |
| `recovery` | | | | yes | none |

| Value | Meaning |
|---|---|
| `bounded` | A queue in memory. With `maxBytes` it is also bounded by size |
| `broadcast` | Drops the oldest entry when full. `lagPolicy: report` fails a receiver that falls behind, saying what it missed; `skipWithNotification` logs and counts the loss |
| `retained` | History kept in a store, read again by a subscriber that returns |
| `qos` | A channel kept in a store, with a read position per subscriber |
| `retention: backpressure` | A full channel makes the producer wait |
| `retention: pruneOldest` | The oldest entries are dropped |
| `gapPolicy: strict` | A receiver that needs a dropped entry fails |
| `gapPolicy: skipWithNotification` | The loss is logged and counted |
| `start: earliest`, `latest`, `{after: <position>}` | Where a new `qos` subscriber begins; a returning one resumes where it was |
| `recovery: {kind: replay, receiptCapacity}` | The producer publishes its outputs again after a restart without duplicating them. `receiptCapacity` is required, at least 1. Requires a store that provides `persistence` and a producer whose output identity is durable |

Rules:

- A `qos` or `retained` connection provides `persistence` and `replay` only
  on a store that provides `persistence`, with `retention: backpressure` and
  `gapPolicy: strict`. A lossy pipe is accepted; it is refused only where a
  subscriber or a `recovery` requires what it lacks. See
  [Connection rules](capabilities.md#connection-rules).
- All `qos` pipes that read one producer port through one store share one
  channel. Their `capacity`, `retention`, `maxEntryBytes` and `recovery` must
  be written the same, and each `subscriber` has one owner; a second input
  that differs, or names the same `subscriber`, is refused at that input,
  naming the first.
- An input from a source with `admission` reads its journal: its `pipe` may
  set only `subscriber` and `start` (see [Admission](#admission)).

The pipes and their runtime behaviour are described in
[Schemas, ports and pipes](schemas-ports-pipes.md) and
[QoS pipes](pipe-qos.md); the guide teaches the choice in
[Select a transport policy](../../lib/docs/developer-guide/README.md#select-a-transport-policy).

## Connection policy

`policy` sets the connection's behaviour. Every key is optional and, except
`stateTransfer`, may take a reference.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `stateTransfer` | `stream` or `{temporaryFile: {maxFileBytes}}` | `stream` | How starting state travels. A temporary file uses the system temporary directory |
| `bootstrapWindow` | `{maxEnvelopes, maxBytes}` | 1024 envelopes and 16 MiB | What is kept for a subscriber while it subscribes |
| `requiredForCreation` | boolean | `false` | The subscriber cannot be created without the producer |
| `requiredForBinding` | boolean | `true` | The connection must bind for the subscriber to run |
| `dynamicallyReplaceable` | boolean | `true` | The connection may be rebound while running |
| `rebindOnSubscriberReplace` | boolean | `false` | Rebind when the subscriber is recreated |
| `activation` | `independent` or `requiresRunning` | see below | Whether the producer must be running before the subscriber starts |
| `propagateFailure` | boolean | `false` | The producer's failure fails the subscriber |
| `fenceProducerOnFailure` | boolean | `false` | The subscriber's failure stops the producer |
| `orphanPermitted` | boolean | `false` | The connection may stay unbound |

`activation` defaults to `requiresRunning` when the input supplies starting
state and `independent` otherwise. When the producer declares that it starts
only after its subscribers (a source whose starting state comes from its
paired bootstrap provider, or one that keeps its subscribers' progress on no
store), the default is `independent`. An `activation` the author writes is
kept. Activation waits must not form a cycle: a subscriber with
`requiresRunning` waits for its producer, a producer with
`waitForSubscribers` waits for its subscribers to be ready, and a producer
that starts after its subscribers waits for them to start. A cycle is refused,
naming it. The guide explains these relationships in
[Use readiness and control relationships](../../lib/docs/developer-guide/README.md#use-readiness-and-control-relationships).

## Bootstrap

`bootstrap` says where a component's starting state comes from.

| Value | Meaning |
|---|---|
| `inputs` | Each input supplies its current state, then its changes. The default |
| `none` | The component starts empty and follows changes |
| `{provider: <name>, pipe: {capacity: <n>}}` | A bootstrap provider supplies the starting state. `pipe` is optional; its capacity defaults to `defaults.bootstrapPipeCapacity` |

- `inputs` and `none` set the default of each input's `initialState`.
- A producer that is working but has no state gives an empty starting state.
- An input with `initialState: true` requires its producer's output to give
  starting state, and is refused when it gives none ("remove `initialState:
  true`, or read a producer that gives starting state").
- With a provider, the inputs are not asked; an input with `initialState`
  is refused.
- The provider must be declared under `bootstrapProviders`, and the
  component's kind must have a bootstrap input port. A provider is named only
  through `bootstrap`, never as an input.
- On a source, a provider supplies the starting state of the source's
  subscribers. A source has no inputs, so its `bootstrap` is absent or names
  a provider. A provider paired with its source (for example
  `drasi.bootstrap-provider/postgres-coordinated-changes`) is named on the source and
  takes no `config`; the source's subscribers leave `bootstrap` at `inputs`.
- A provider that does not pair with what it serves is refused when the
  definition is matched, naming the mismatch.

The guide teaches bootstrap in
[Join snapshots to live input](../../lib/docs/developer-guide/README.md#11-join-snapshots-to-live-input).

## Admission

`admission` turns on a source's durable journal: every write the source
accepts from outside the graph is kept, a restart loses none, and a write
retried after a lost reply is not added twice.

```yaml
sources:
  orders-api:
    kind: drasi.source/http
    admission:
      stateStore: main           # required
      capacity: 10000
      maxProducers: 64
      receiptsPerProducer: 128
      maxEntryBytes: 67108864
```

| Field | Default | Notes |
|---|---|---|
| `stateStore` | required | A declared store that provides `persistence` and `indexedState`. A volatile store is refused |
| `capacity` | 10000 | At least 1 |
| `maxProducers` | 64 | The writers the journal keeps sessions for |
| `receiptsPerProducer` | 128 | The receipts kept per writer |
| `maxEntryBytes` | 67108864 (64 MiB) | The largest entry accepted |

- Allowed on a source whose factory declares source admission and on an
  `application` source. Refused elsewhere: "kind `…` does not admit writes
  from outside the graph". The source must have exactly one output port.
- The journal never drops an accepted write, so `admission` has no
  `retention`. A full journal refuses a submission at its deadline with a
  response the writer can act on; see
  [Runtime failures](errors.md#admission-full).
- DrasiLib generates the journal as one `qos` channel on the source's output
  port. Every input that reads the source reads the journal: its `pipe` may
  set only `subscriber` and `start`, and any other setting is refused ("remove
  `…`, or remove `admission` from `…`").
- A source with `admission` that nothing reads yet is valid; it refuses
  writes until a component reads it.

The guide teaches it in
[Alternative: durable source admission](../../lib/docs/developer-guide/README.md#alternative-durable-source-admission).

## Delivery, snapshots and recovery

**`delivery`** (reactions with delivery tracking): `maxStreams` (the most
input streams tracked) and `receiptsPerStream` (the receipts kept per stream),
both required and at least 1. Required when the reaction's factory declares
delivery tracking ("kind `…` needs `delivery`"); allowed on an `application`
reaction. Delivery tracking is kept on the component's store, which must
provide `persistence`. See
[Complete business work](../../lib/docs/developer-guide/README.md#13-complete-business-work).

**`snapshots`** (components that read current output):

| Field | Default | Notes |
|---|---|---|
| `outputs` | the component's inputs | The outputs it may read the current state of, as `name` or `name.port` |
| `maxReaders` | `defaults.snapshots.maxReaders` (16) | At least 1 |
| `timeoutMs` | `defaults.snapshots.timeoutMs` (300000) | |

**`recovery`** (components with inputs): what must survive a failure.

| Field | Values | Default |
|---|---|---|
| `failureScope` | `processRestart` | omitted: for the life of the process |
| `guarantees` | list of `acceptance`, `replay`, `committedProcessing`, `publication`, `externalEffects` | none |

The compiler refuses what the definition's pipes and stores cannot give; the
graph checks the rest when it is built:

| Guarantee | Refused when |
|---|---|
| any guarantee but `acceptance` | the component has no data input; or a data connection on its recovery path (every connection that reaches it through data inputs) is a `broadcast` pipe, or a `qos` or `retained` pipe with `retention: pruneOldest` or `gapPolicy: skipWithNotification`, or, with `failureScope`, a `qos` or `retained` pipe on a volatile store |
| `committedProcessing` | the component has `publication: nonAtomic`; or, with `failureScope`, its store provides no `persistence` |
| `publication` | a connection that reads the component is not a `qos` or `retained` pipe that keeps its output, under the same pipe rules |
| `externalEffects` | always in a definition: no component on a definition's path declares exactly-once delivery of its destination |

See
[State a failure boundary](../../lib/docs/developer-guide/README.md#state-a-failure-boundary).

## Stores, secret stores and identity providers

```yaml
stateStores:
  main:
    kind: drasi.state-store/rocksdb  # a state-store kind
    version: "1"                     # optional, as for a component
    description: Durable indexes.
    temporary: false
    config: {path: ./data/indexes}
  history:
    kind: drasi.state-store/memory
    config: {enableArchive: true}
secretStores:
  vault:
    kind: drasi.secret-store/file
    config: {path: /run/secrets/drasi.json}
identityProviders:
  db-login:
    kind: drasi.identity-provider/test
    config: {}
    context: {tenant: shop}
```

| Field | Entry | Type | Default | Notes |
|---|---|---|---|---|
| `kind` | all | string | required | A resource kind the host registers ([`with_provider_registry`](settings.md#builder-settings)), `drasi.<role>/application`, or for a store `drasi.state-store/memory` |
| `version` | all | string | the single registered version | Refused on application and memory kinds |
| `description` | all | string | none | |
| `config` | all | map | `{}` | Validated by the resource kind's published schema, then by the kind's own rules (for a plugin provider, its `validate`), whose refusal is reported at the setting it names (`<section>.<name>.config.<setting>`) with `[R7]`. Refused on application kinds. A secret store's `config` may use only `${env:NAME}` and `${env-json:NAME}` references: DrasiLib refuses a secret reference there ("secret store `…` may reference only the environment in its own settings (`${env:NAME}` or `${env-json:NAME}`), not a secret"), and the Host refuses any other reference when it checks the change ("secret-store configuration field … may reference only the environment (env:NAME or env-json:NAME)") |
| `temporary` | stores | boolean | `false` | A private, empty location removed at shutdown |
| `context` | identity providers | map of strings | `{}` | Properties fixed by the operator; they override properties components supply |

**Stores.**

- `memory` always exists, needs no declaration and is volatile.
- `kind: drasi.state-store/memory` declares a further memory store. Its one setting is
  `enableArchive` (default `false`): keep each element's history, which
  past-value query functions need. Any other setting is refused.
- A store **provides `persistence`** when its committed data survives a
  process restart; its kind's declaration says when it does
  (`drasi.state-store/rocksdb` unless temporary, `drasi.state-store/garnet`
  with `durability: processRestart`, which says the server keeps its data
  across a restart). `memory`, a
  temporary store and an application store whose object declares no such
  durability provide no `persistence`; all keep `indexedState` and
  `keyValueState`. See [Capabilities](capabilities.md#resource-kinds).
- `kind: drasi.state-store/application` declares a store the program builds and supplies under
  the same name: through `DrasiLibBuilder::with_state_store(name, …)`, or
  the host resolver's application stores. A start whose configuration has an
  application store neither supplies is refused.
- `temporary: true` asks for a new subdirectory of the instance's temporary
  directory (`DrasiLibBuilder::with_temporary_directory`). DrasiLib fills the
  setting the state-store kind marks as its location (`x-drasi-location`); an author
  who writes it is refused. Refused on memory and application kinds, on a kind
  that marks no location setting, and in an instance without a temporary
  directory.

**Secret stores** resolve `${secret:…}` references. **Identity providers**
supply credentials to components that name them in `identity` or through
`defaults.identity`. The guide covers both in
[Resolve credentials and secrets explicitly](../../lib/docs/developer-guide/README.md#resolve-credentials-and-secrets-explicitly).

The instance's configuration store is not declared in a definition; it is a
builder setting ([`with_configuration_store`](settings.md#builder-settings)).

## Instance settings

`instance` is stored and diffed like the rest of the definition. A builder
call overrides the matching setting for that process only; the stored value,
and so the export, stays as written. The [settings reference](settings.md)
lists the matching builder methods.

| Key | Type | Default | Notes |
|---|---|---|---|
| `id` | string | `drasi-lib` | Read only when the builder sets no ID. It selects the stored configuration: applying a definition for another instance is refused. Takes no reference |
| `allowExternalComponentIds` | boolean | `false` | Fixed at seeding: a change is refused. An instance built without a definition is seeded by the first one applied to it. Takes no reference |
| `activationTimeoutMs` | integer | 300000 | Per-component activation deadline |
| `startupTimeoutMs` | integer | 600000 | Whole-startup deadline |
| `shutdownTimeoutMs` | integer | 60000 | Whole-stop deadline |
| `constructionTimeoutMs` | integer | 5000 | Per-component construction deadline |
| `resourceConstructionTimeoutMs` | integer | 30000 | Per-resource construction deadline |
| `cleanupTimeoutMs` | integer | 5000 | Per-owner cleanup deadline |
| `feedbackShutdown` | boolean | `false` | Drain same-graph feedback before a whole-graph stop |
| `telemetry` | map | see below | DrasiLib's own telemetry settings |

`telemetry` (where traces and metrics are sent stays the builder's choice):

| Key | Type | Default |
|---|---|---|
| `profile` | `off`, `basic`, `debug` or `persistence` | `off` |
| `tracing` | boolean | `true` |
| `metrics` | boolean | `true` |
| `excludeMetrics` | list of substrings; a metric whose name contains one is excluded | `[]` |
| `sampling` | `always`, `never`, or a fraction from 0 to 1 | `always` |
| `requireDistributedTracing` | boolean: refuse to start without it | `false` |
| `requirePluginMetrics` | boolean: refuse to start without it | `false` |
| `requirePluginQueryObservations` | boolean: refuse to start without it | `false` |
| `handledBranchLatency` | `{maxRecords, maxBytes}`: source-to-reaction timing; `{}` turns it on with the default limits | absent: off |
| `traceDirectives` | the filter that selects recorded spans, in the text form `TelemetryOptions::with_trace_directives` takes | absent |
| `linkLimits` | `{maxLinks, maxBytes}` per span | 128 and 65536 |

A change to an instance setting other than `id` and
`allowExternalComponentIds` takes effect when the instance is next built.

## Defaults

`defaults` is stored, so a component added later through an edit gets the
same defaults.

| Key | Type | Default | Notes |
|---|---|---|---|
| `stateStore` | store name, or `{sources, bootstrapProviders, continuousModels, reactions, services}` with a store per role | `memory` | Must name a declared store |
| `identity` | identity provider name | none | The provider of every component that takes credentials and names none |
| `autoStart` | boolean | `true` | |
| `pipeCapacity` | integer ≥ 1 | 32 | The capacity of a `bounded` or `broadcast` pipe that names none |
| `bootstrapPipeCapacity` | integer ≥ 1 | `pipeCapacity` | The capacity of a bootstrap provider's pipe |
| `pipeRequirements` | list | `[]` | Capabilities every pipe of the graph must have: `fifoPerStream`, `rankedEventOrder`, `backpressure`, `durableAcceptance`, `explicitAcknowledgement`, `replay`, `retainedHistory`, `transactions`, `exactlyOnce`. A pipe that lacks one is refused |
| `snapshots` | `{maxReaders, timeoutMs}` | 16 and 300000 | The limits of [`snapshots`](#delivery-snapshots-and-recovery) |

## Isolation groups

A component with `isolation: <group>` runs in a child DrasiLib instance in its
own process, shared by every component of that group. Connections that cross
the boundary go through generated bridges: components of DrasiLib's built-in
bridge kinds `drasi.source/bridge` and `drasi.reaction/bridge`, which are not
plugins.

```yaml
isolation:
  parsers:
    description: Untrusted parsing plugins.
continuousModels:
  parse:
    kind: drasi.continuous-model/view
    isolation: parsers
    config: {middleware: [], pipeline: []}
```

- `isolation` (the section) holds each group's settings: only
  `description`. A group used but not declared takes the defaults.
- A group name is 1 to 64 ASCII letters, digits, `-` or `_`.
- The program must give the instance a host that runs child instances
  (`DrasiLibBuilder::with_isolation_host`) and a temporary directory, and
  register the built-in bridge (`drasi_bridge::built_in()`) with the host's
  plugin registry, so that its kinds resolve.
- Refused across a boundary: an `application` component in a group; a
  control input; a bootstrap provider in another instance than its source;
  `snapshots` outputs; a `qos` or `retained` pipe (the bridge is volatile); an
  input from a source with `admission` in another instance; a producer whose
  records carry no namespace the bridge can name. A host's own component
  never runs in a group.

The guide teaches isolation in
[Run components in a separate process](../../lib/docs/developer-guide/README.md#run-components-in-a-separate-process).

## Values and references

A reference stands for a value from the context the instance runs in. It is
stored as written and resolved again at every start, apply and preview, so a
changed variable or parameter takes effect at the next start. A secret is
never stored: it stays a reference that the host resolves when it builds the
component.

| Form | Meaning |
|---|---|
| `${env:NAME}` | An environment variable. Unset is an error |
| `${env:NAME:-default}` | As above, with `default` when unset. Only `env:` takes a default |
| `${env-json:NAME}` | An environment variable holding JSON |
| `${secret:NAME}` | A secret from the definition's only secret store |
| `${secret:<store>/NAME}` | A secret from the named secret store (the store is the text before the first `/`) |
| `${secret-json:NAME}`, `${secret-json:<store>/NAME}` | A secret holding JSON |
| `${param:NAME}` | A [parameter](#parameters) of this run |
| `${definition:dir}` | The directory of the definition file, filled when the file is loaded |

Where a reference may appear:

| Position | Takes |
|---|---|
| Anywhere inside a `config` block (component, input, store or provider) | any reference, as the whole value; a parameter also inside a longer string |
| A setting outside `config`: a capacity, size, count or timeout; `instance` timeouts and `feedbackShutdown`; `telemetry`'s settings; `defaults.pipeCapacity`, `bootstrapPipeCapacity` and `snapshots`; a pipe's settings other than `kind` and `stateStore`; a `policy` key other than `stateTransfer` (whose `maxFileBytes` takes one); `bootstrapWindow`; `admission`'s numbers; `delivery`; `snapshots`' numbers; a bootstrap pipe's `capacity` | `${env:…}` or `${param:…}` as the whole value; a parameter also inside a longer string setting |
| The graph's shape: names, `kind`, `version`, `id`, `instance.id`, `from`, `port`, `toPort`, `as`, `stateStore`, `identity`, a bootstrap provider, `controlInputs`, `streams`, `inputMerge`, `completion`, `autoStart`, a pipe's `kind`, a `qos` recovery's `kind`, `recovery`, `publication`, `waitForSubscribers`, `isolation`, `temporary`, `defaults.pipeRequirements`, `allowExternalComponentIds`, `context`, `description`, `stateTransfer` | no reference: "`…` takes no reference: it is part of the graph's shape, …" (the loader adds "or a setting written literally"; the compiler "so a change at start would rename, rewire or remove components; write its value") |

Rules:

- `${` starts a reference only before `env:`, `env-json:`, `secret:`,
  `secret-json:`, `param:` or `definition:`. Any other `${` is literal text,
  so templates such as `{{after.total}}` need no escape. `$${` writes a
  literal `${` before one of those words.
- An environment or secret reference is always the whole value: "a reference
  inside a longer string is allowed only for a parameter".
- A secret reference is allowed only inside `config`.
- `${secret:NAME}` needs exactly one secret store in the definition; with
  none or several it is refused ("declare one under `secretStores`", "write
  `${secret:<store>/NAME}`"). `${secret:<store>/NAME}` must name a declared
  secret store.
- A setting the plugin marks secret takes only `${secret:…}` or `${env:NAME}`
  (no default). A literal there is refused ("this setting is secret: write
  `${secret:NAME}` or `${env:NAME}`; a literal or a parameter is refused"),
  and so is a parameter ("a parameter cannot fill a secret setting; write
  `${secret:NAME}` or `${env:NAME}`").
- A resolved string is converted to the integer, number or boolean the
  setting's schema expects; a value the setting does not take is refused,
  naming the reference.
- `${definition:dir}` is refused in a definition given as text.
- A start whose newly resolved values fail a check is refused, naming the
  field and the reference. A component whose `config` fails with this run's
  values is not created and is reported failed; the rest start.
- Making a value permanent (`DrasiLib::make_values_permanent`) replaces a
  selected environment or parameter reference with its current value, as a
  recorded configuration change. A secret is never made permanent.

## Parameters

```yaml
parameters:
  THRESHOLD:
    default: 25
    description: Temperature threshold in °C.
  PROFILE:
    env: DRASI_PROFILE
    default: basic
instance:
  telemetry:
    profile: ${param:PROFILE}
```

| Field | Type | Meaning |
|---|---|---|
| `default` | any JSON value | The value when neither the host nor `env` supplies one |
| `description` | string | What the parameter means |
| `env` | string | An environment variable to read when the host supplies no value |

- A value comes from the parameters the host gives for this run
  (`DrasiLibBuilder::with_parameters`), else from the variable `env` names
  when it is set, else from `default`. A parameter with none of these is
  refused ("parameter … has no value"), and so is a value given for an
  undeclared parameter.
- An environment value is text, converted to the type of `default` when
  there is one.
- A parameter name is non-empty with no whitespace, control characters,
  `$`, `{` or `}`. `env` is non-empty, without `=`, whitespace or control
  characters.
- A parameter cannot fill a secret setting.
- The declarations are stored and exported; the values of a run are not.

## Plugin settings

`config` holds the plugin's settings, named as its published schema names
them. DrasiLib reads the schema's markers:

| Marker | Meaning |
|---|---|
| `x-drasi-derived: <setting>` | A setting DrasiLib fills from the graph. Writing one is refused: "`…` is a derived setting (`…`): DrasiLib fills it in from the graph" |
| `x-drasi-ref: component` | The author writes a component's name; DrasiLib stores its ID |
| `x-drasi-ref: namespace` | The author writes `name` or `name.port`; DrasiLib stores the namespace that output's records carry. Refused for a producer whose records take their namespace from their input, or that declares none |
| `x-drasi-nested: steps` | A list of step entries (`name`, `kind`, `version`, `id`, `config`), for a component that runs steps as one commit ([transaction model](transaction-model.md)) |
| `x-drasi-keys: inputLabels` | An object whose keys select inputs by label |
| `x-drasi-location: true` | A store's location setting, filled for a `temporary` store |
| `x-drasi-change: state`, `runtime` or `live` | What a change to the field means for the component; see [Fingerprints](capabilities.md#fingerprints-and-change-marks) |

The derived settings:

| Derived setting | Value |
|---|---|
| `stream` | The stream name of the primary output port |
| `inputs` | One item per input, in order: the producer's ID and port, plus the input's `config` |
| `inputLabels` | A map from each input's label to its producer's ID and port |
| `inputStreams` | The stream name of each input, in order |
| `bootstrap` | Whether `bootstrap` names a provider or any input supplies starting state |
| `volatile` | Whether the component's store provides no `persistence` |
| `publication` | The component's `publication` |
| `componentId`, `instanceId`, `graphId` | The component's, the instance's and the graph's ID |

The factory validates `config` against its schema, refusing a value outside
a field's allowed values or range at that setting ("configuration field … is
below its minimum"), and then applies its own rules through its pure
`declare`, which may refuse a setting by name (a `ConfigurationRefusal`).
DrasiLib asks `declare` for each component a change adds or updates, with the
current values of its environment references, and reports a refusal at the
setting it names with the rule `[R7]`. Secret references are passed to
`declare` as written, so a refusal of a setting that holds one is ignored. A
plugin's ports cannot depend on a derived setting.

## Application components

`kind: drasi.<role>/application` declares a component the program constructs and supplies
by name (`DrasiLibBuilder::with_application_component`). Its ports follow
from its role: a source has `out`, a continuous model `in` and `out`, a
reaction `in` (and the bootstrap input `bootstrap` when its constructor
declares a snapshot input), a bootstrap provider `snapshot`, a service none.
It takes no `config` and no `version`. `stateStore`, `identity`,
`admission` (on a source) and `delivery` (on a reaction) are allowed
whenever they are written; a reaction needs `completion`. A declared name
with no constructor, or a constructor for a name that is not declared, is
refused at build. See
[Application components](application-components.md) and the guide's
[Use the application callback](../../lib/docs/developer-guide/README.md#use-the-application-callback).

## Applying a definition

A definition is used two ways. Given to a new instance (the builder's
`with_definition`, `with_definition_yaml` or `with_definition_file`, joined
by the entries `with_source`, `with_continuous_model` and `with_reaction`
add), it **seeds** the configuration: with a durable configuration store
only when the store holds none for the instance. Given to
`DrasiLib::apply_definition`, it is the instance's **desired state**.

| `ApplyMode` | Meaning |
|---|---|
| `Replace` (default) | The definition is the whole graph: what it adds is created, what differs is updated by the plan its fingerprints give, what it omits is removed with everything it holds |
| `Merge` | The definition adds and updates; nothing is removed. Names also resolve to components, stores and providers the instance has. `instance` and `defaults` may be written only as the instance has them |

- Entries match current components by `id`, then by name. Renaming a
  component without its `id` removes it and adds a new one; with its `id`
  it is a rename.
- Refused at apply: a definition for another instance; a changed
  `allowExternalComponentIds`; a changed `kind` or move to another isolation
  group with `id` (remove `id` to replace it); a version-only change of a
  component; an `application` component changed in place (only a rename, or
  the `replace` directive); a second update of a component whose update is
  incomplete; new inputs of a built component whose factory binds its own
  inputs (use the `replace` directive).
- A changed store, secret store or identity provider entry is planned from
  the change of its fingerprints, and is built again with the components
  that use it. A state store's `runtime` setting, a secret store's or an
  identity provider's settings, and a value no fingerprint sees keep those
  components' state. A state store's `state` setting (every unmarked one), or
  another kind, version or `temporary`, discards the data its running users
  keep there, so it needs the `retire` directive; see
  [Resource dependencies](managed-configuration.md#resource-dependencies).
- `ApplyOptions` carries the `mode`, `request_id` (idempotency: generated
  when omitted; a replayed request returns the original receipt and change),
  `expected_revision` (refuse unless the configuration is at that revision)
  and the request's `directives`.
- A refused request returns `DrasiError::InvalidConfig` ("the request is
  refused") carrying the `DefinitionError`, each problem at its place in the
  definition; see [Apply refusals](errors.md#apply-refusals).
- `DrasiLib::preview_definition` computes the same change without committing
  it. The change format is described in
  [Accept a revision, then reconcile it](../../lib/docs/developer-guide/README.md#accept-a-revision-then-reconcile-it).

## Directives

Directives are one-time instructions that travel with a request in
`ApplyOptions::directives`. They are never written in a definition and are
recorded in the configuration change.

| Directive | Meaning |
|---|---|
| `Replace(names)` | Recreate these components, even if unchanged |
| `Restart(names)` | Restart these components: a running one without reconstructing it; a stopped one starts; a failed one is retried, and rebuilt with its state kept when its failure left it unusable. The directive completes once each start was attempted; a repeat failure stays on the component |
| `Retire` | Authorise retiring the recovery domain the request removes, deleting its data |

A name that is not a component of the configuration the request produces is
refused at `directives[i].replace[j]` (or `restart`). See
[Retire a managed durable path without discarding work](../../lib/docs/developer-guide/README.md#retire-a-managed-durable-path-without-discarding-work).

## Normal form and export

`DrasiLib::export_definition` and `drasi_lib::definition::export` write the
stored configuration as a definition in normal form; `normalize` gives a
definition's normal form. A definition and its normal form compile to the
same configuration.

1. `version` first, then the sections in the order of [Layout](#layout);
   empty sections are omitted.
2. Map keys are sorted. Lists keep their order, except `controlInputs` and
   `recovery.guarantees`, which are sorted.
3. `${definition:dir}` is substituted; every other reference is written as
   stored, with the `parameters` that declare them. A secret reference takes
   its shortest spelling: `${secret:NAME}` when the definition declares one
   secret store and the name has no `/`, else `${secret:<store>/NAME}`.
4. No anchors, aliases or comments.
5. A field the author did not write is omitted; one the author wrote is kept
   as written, even when it equals its default.
6. `config` holds exactly the keys the author gave, without derived settings;
   component IDs are written as names.
7. An input uses its shortest form: `name`, then `name.port`, then the map.
   `as` is written when the author wrote it or it differs from its default.
8. `bootstrap: none` is written when the component has inputs and none asks
   for starting state; otherwise an input that does not supply it carries
   `initialState: false`. An input written with `initialState: true` keeps
   it.
9. Every component, store and provider with a factory carries `version`.
10. `id` and `instance.id` are omitted unless the export asks for them
    (`ExportOptions::exact` writes every component and step ID and
    `instance.id`; `ExportOptions::authored_ids` the component and step IDs
    the author wrote).
11. Generated components (a scheduled source, bridges) and host-owned
    components never appear.

An export refuses, listing every item, a configuration that holds what a
definition cannot say: a custom resource entry or one with no recorded
origin, an external pipe, a retained pipe with no record of its store, a
component the program supplied as an object, a connection waiting for an
undeclared endpoint, a component or step whose kind is not registered, a
literal in a secret setting, or an ID that names no component.
`DrasiLib::export_definition` returns the refusal as
`DrasiError::InvalidConfig` carrying `ExportRefused`; see
[Export refusals](errors.md#export-refusals).
See [Export useful definitions](../../lib/docs/developer-guide/README.md#export-useful-definitions).

### Round-trip guarantees

For exportable authored configuration, with the same registered implementation
versions, equivalent host facts and the same environment and parameter values:

1. Exporting the stored state seeded from a definition gives that definition's
   normal form.
2. Seeding another instance from an export and exporting again gives the same
   definition.
3. Compiling an export reconstructs the configuration, apart from newly
   allocated component and step IDs and the identities and fingerprints derived
   from them. Against the original current state, matching keeps its IDs.
4. Applying the default export of the current configuration back to its
   instance, in either `Replace` or `Merge` mode and without directives,
   produces no configuration change and does not advance the definition revision.

An exact export also preserves allocated IDs, but recompiling it records every
written ID as authored. Use `ExportOptions::authored_ids` to preserve which
component and step IDs were authored rather than allocated. These guarantees
concern configuration, not a copy of processing state or external data.

The [corpus laws](../../components/host-sdk/tests/definition_corpus/laws.rs)
exercise these guarantees; the
[corpus contract](../../components/host-sdk/tests/definition_corpus/documents/README.md)
describes their coverage and exclusions.

## Complete example

```yaml
version: 1
parameters:
  MINIMUM:
    default: 5
    description: Stock level below which a product is reported.
instance:
  id: stockroom
  shutdownTimeoutMs: 30000
defaults:
  pipeCapacity: 8
sources:
  inventory:
    kind: drasi.source/http
    config:
      host: 127.0.0.1
      port: ${env:INVENTORY_PORT:-9080}
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    inputs: [inventory]
    bootstrap: none
    config:
      query: |
        MATCH (p:Product)
        WHERE p.quantity < ${param:MINIMUM}
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  alerts:
    kind: drasi.reaction/application
    completion: handled
    inputs: [low-stock]
  webhook:
    kind: drasi.reaction/http
    inputs: [low-stock]
    config:
      url: http://127.0.0.1:9082/reorders
      timeoutMs: 5000
```

From this DrasiLib derives each component's ID and stream, the three
connections (each a `bounded` pipe of 8), the query's derived `stream`,
`inputs`, `bootstrap`, `volatile` and `publication` settings, and the
resource entries each factory needs. The program supplies the `alerts`
constructor; the host registers the HTTP source, query and HTTP reaction
kinds.
