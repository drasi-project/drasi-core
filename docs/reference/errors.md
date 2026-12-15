# Errors and refusals

What DrasiLib reports when a definition, an apply or a start is refused, and
the failures a running instance reports. Each entry gives where the problem
is reported, what the message means and how to fix it. Messages are quoted
with `…` for the parts that name your components, settings and values.

The developer guide teaches diagnosis in
[Diagnose a real failure](../../lib/docs/developer-guide/README.md#diagnose-a-real-failure)
and [Preserve errors across cleanup](../../lib/docs/developer-guide/README.md#preserve-errors-across-cleanup).

## Contents

- [Error types](#error-types)
- [Graph definition refusals](#graph-definition-refusals)
  - [Document](#document)
  - [Names, kinds and versions](#names-kinds-and-versions)
  - [Component fields](#component-fields)
  - [Inputs](#inputs)
  - [Pipes and admission](#pipes-and-admission)
  - [Bootstrap](#bootstrap)
  - [Stores and providers](#stores-and-providers)
  - [References and parameters](#references-and-parameters)
  - [Plugin settings](#plugin-settings)
  - [Isolation](#isolation)
  - [Transaction steps](#transaction-steps)
  - [Recovery](#recovery)
- [Compatibility refusals](#compatibility-refusals)
- [Apply refusals](#apply-refusals)
- [Start refusals](#start-refusals)
- [Export refusals](#export-refusals)
- [Runtime failures](#runtime-failures)

## Error types

**`DrasiError`** is the public error of every `DrasiLib` operation
(`drasi_lib::error::Result`). Match `error.classification()`, not the outer
variant: an error that keeps its underlying cause is `Internal` with the
category attached, and `error.downcast_ref::<T>()` reaches a typed cause.

| Kind | Message | Meaning |
|---|---|---|
| `ComponentNotFound { role, subject }` | "… '…' not found" | No component has the requested name or ID |
| `AlreadyExists { role, subject }` | "… '…' already exists" | A component with that name or ID exists |
| `InvalidConfig { message }` | "Invalid configuration: …" | The supplied configuration is refused. A refused definition request carries its `DefinitionError` as the cause |
| `InvalidState { message }` | "Invalid state: …" | The operation is not valid in the current state |
| `Validation { message }` | "Validation failed: …" | A builder or input setting is invalid (for example a zero timeout) |
| `OperationFailed { role, subject, operation, reason }` | "Failed to … … '…': …" | A component operation (start, stop, remove and others) failed |
| `Internal(anyhow::Error)` | the cause's chain | An underlying error, kept whole |

Typed causes found with `downcast_ref`:

| Type | Message | Meaning |
|---|---|---|
| `DefinitionError` | "invalid graph definition: …", or "invalid graph definition (N problems)" followed by one line per problem | Every problem of a definition, each a `DefinitionIssue` with a `location` (`continuousModels.late-orders.config.query`, `reactions.notify.inputs[1].as`; empty for the document) and a `message`. A load or compile reports every problem it finds |
| `ExportRefused` | "the stored configuration cannot be exported as a definition: …" | What the stored state holds that a definition cannot say; see [Export refusals](#export-refusals) |
| `PartialStartError` | "instance startup was partial; inspect component failures and stop before restarting: …" | A start was accepted but not every requested component became available. The instance stays running; stop it before retrying `start` |
| `OperationFailures` | one line per cause | Keeps every cause of a multi-part failure; its source chain follows only the first |
| `ComponentNotFoundError` | "… not found: …" | A lookup by UUID found nothing |
| `ManagementError` | see [Apply refusals](#apply-refusals) | A revision, request or store conflict of the configuration store |
| `GraphError` | see [Runtime failures](#runtime-failures) | A graph or component-handle operation failed |

**Failure kinds.** A component's failure carries one `drasi_contracts::FailureKind`
across the plugin interface: `transient`, `permanent`, `configuration`,
`authentication`, `resetRequired`, `unsupported` or `cancelled`. Only
`transient` and `cancelled` are retried on the same owner; see the
[glossary](../glossary.md#failures).

**Host SDK errors.** `drasi_host_sdk::HostError` has a `kind()`: `Load`
(loading, validating or registering a plugin library), `Registry` (resolving,
downloading or verifying a plugin in a registry), `Fetch` (fetching a plugin
file) and `Lockfile`. Its text and source chain are the cause's.

## Graph definition refusals

Returned by `GraphDefinitionExt::from_yaml` and `from_path` (loading), by
`DrasiLibBuilder::build` for a seeding definition, and by `apply_definition`,
`preview_definition` and `make_values_permanent` as `DrasiError::InvalidConfig`
carrying the `DefinitionError`. The format is in
[Graph definition format](graph-definition.md).

### Document

| Message | Location | Fix |
|---|---|---|
| "the document is not YAML: …" | the document | Fix the YAML syntax |
| "a graph definition is a map of sections" | the document | Write the sections as a YAML map |
| "unsupported format version …; this release reads version 1" | `version` | Write `version: 1` |
| "unknown key" | the key | Remove it, or fix its spelling; only `config` blocks take any key |
| A type error from the format's schema | the value | Write a value of the field's type |
| "cannot read …" | the document | `with_definition_file` or `from_path` could not read the file |
| "`…` takes no reference: it is part of the graph's shape, so a change at start would rename, rewire or remove components; write its value" | the field | Write a literal; see [where references are allowed](graph-definition.md#values-and-references) |

### Names, kinds and versions

| Message | Location | Fix |
|---|---|---|
| "invalid component name: …" | the component | Use a non-empty name without whitespace or control characters |
| "component `…` is also declared under …; component names are unique across all role sections" | the component | Rename one |
| "kind `…` is a … component; declare it under …" | `kind` | Move the entry to the section of its role |
| "kind `…` is not registered" | `kind` | Register the plugin with the host, or fix the kind; there are no aliases |
| "kind `…` is internal: DrasiLib generates it and a definition cannot name it" | `kind` | Remove the component; DrasiLib generates it |
| "kind `…` has several registered versions (…); write `version`" | `version` | Write the version to use |
| "kind `…` has no registered version `…`; registered: …" | `version` | Write a registered version, or omit it when only one is registered |
| "the factory of kind `…` described a component that disagrees with its registered identity" | `kind` | A defect of the plugin |
| "names beginning with `…` are reserved for the components host `…` adds; choose another name" | the component | Rename it |
| "a component of host `…` is named with its prefix `…`" | the component | Rename it |
| "`…` and `…` resolve to one component (…)" | the second entry | Two entries name one component, by `id` and by name; remove one |
| "the predictable ID of `…` is …, which `…` has; IDs are unique in an instance: give `…` an `id`, or remove the `id` `…` writes" | the component | Follow the message |
| "the instance has no component …; a new component with a chosen ID needs instance.allowExternalComponentIds" | `id` | Remove `id`, or seed the instance with `allowExternalComponentIds: true` |

### Component fields

| Message | Location | Fix |
|---|---|---|
| "an application component has no factory, so it takes no `version`" | `version` | Remove it |
| "an application component takes no `config`; a component that needs settings registers a factory with its own kind" | `config` | Remove it, or register a factory |
| "`admission` applies only to a source" | `admission` | Remove it |
| "`delivery` applies only to a reaction" | `delivery` | Remove it |
| "`publication` applies to a plugin with indexed processing, not an application component" | `publication` | Remove it |
| "kind `…` takes no `publication`: it has no indexed processing" | `publication` | Remove it |
| "an application reaction says when it completes an input: `accepted` or `handled`" | the component | Add `completion` |
| "`completion` applies only to a reaction" / "`completion` applies to an application reaction; kind `…` declares its own" | `completion` | Remove it |
| "kind `…` has no delivery tracking" | `delivery` | Remove it |
| "kind `…` reads no current output" | `snapshots` | Remove it |
| "kind `…` takes no credentials" | `identity` | Remove it |
| "kind `…` keeps no state" | `stateStore` | Remove it |
| "kind `…` needs `delivery`" | the component | Add `delivery: {maxStreams, receiptsPerStream}` |
| "kind `…` needs `admission`" | the component | Add `admission` |
| "kind `…` requires `identity`; name an identity provider in `identity` or `defaults.identity`" | the component | Name an identity provider |
| "kind `…` requires `persistence` of its store; store `…` provides none: name a store that provides `persistence`" | `stateStore`, or the component | Name a durable store |
| "kind `…` needs its `…` slot bound, and this definition gives nothing for it" | the component | Give the field that binds the slot |
| "kind `…` has the dependency slot `…` (…), which a definition cannot bind; such a factory is used through the low-level API" | `kind` | Build the component through `drasi_lib::graph` instead |
| "kind `…` accepts no resource in its `…` slot" | `kind` | A defect of the plugin |
| "`waitForSubscribers` applies to a component with output ports; kind `…` has none" | `waitForSubscribers` | Remove it |
| "`…` is not a data output port of kind `…`" | `streams.…` | Name a data output port |
| "a component cannot be its own control input" | `controlInputs[i]` | Remove it |
| "… is at least 1" (`maxStreams`, `receiptsPerStream`, `maxReaders`, `capacity`, …) | the setting | Write a positive value |
| "`…` (kind `…`) has no data output port `…`" | `snapshots.outputs[i]` | Name a data output port |

### Inputs

| Message | Location | Fix |
|---|---|---|
| "kind `…` has no input port, so it reads no inputs" | `inputs` | Remove the inputs |
| "`…` is a …, which has no outputs to read" | `inputs[i]` | A reaction or service is not a producer |
| "`…` is a bootstrap provider, which is named only through `bootstrap`" | `inputs[i]` | Name it in `bootstrap: {provider: …}` |
| "… requires component `…`; this definition declares no component `…`: declare it, or name a component this definition declares" | `inputs[i]` and other naming fields | Declare the producer, or fix the name |
| "`…` (kind `…`) has no data output port `…`" | `inputs[i]` | Name an existing port |
| "`…` (kind `…`) has no primary data output port; name the port" | `inputs[i]` | Use `name.port` or `port` |
| "kind `…` has no data input port `…`" / "kind `…` has no primary input port: …" | `inputs[i]` | Fix `toPort` |
| "inputs[…] already reads `…` port `…` into port `…`" | `inputs[i]` | Remove the duplicate |
| "kind `…` takes no input labels, so nothing would read `as`" | `inputs[i].as` | Remove `as` |
| "inputs[…] and inputs[…] both have the label `…`; give one a different `as`" | `inputs[i].as` | Make the labels unique |
| "kind `…` takes no per-input settings" | `inputs[i].config` | Remove the input's `config` |
| "`component` is derived from the input; an author never writes it" (also `port`) | `inputs[i].config.…` | Remove it |
| "`…` selects no input of `…`: a key is an input's label or the last dotted segment of one (labels: …)" | the key in `config` | Use a label of one of the inputs |

### Pipes and admission

| Message | Location | Fix |
|---|---|---|
| "`…` does not apply to a … pipe" | the pipe setting | Remove it, or choose the pipe kind that takes it |
| "a qos pipe names its `stateStore`" / "a retained pipe names its `stateStore`" | `pipe` | Add `stateStore` |
| "a qos pipe names its `capacity`" / "a retained pipe names its `capacity`" | `pipe` | Add `capacity` |
| "capacity is at least 1" / "maxEntryBytes is at least 1" / "a pipe capacity is at least 1" | the setting | Write a positive value |
| "replay recovery names its `receiptCapacity`, at least 1" | `pipe.recovery` | Add `receiptCapacity` |
| "this qos pipe shares its channel with the one at …, and their capacity, retention, maxEntryBytes and recovery must be written the same" | `pipe` | Write the same settings on both inputs |
| "subscriber `…` of this channel is already read at …: give each input its own `subscriber`" | `pipe.subscriber` | Give each input its own `subscriber` |
| "this input sets `…` on its pipe from `…`; `…` has `admission` and offers only its journal, whose subscribers set only `subscriber` and `start`: remove `…`, or remove `admission` from `…`" | `pipe.…` | Follow the message |
| "kind `…` does not admit writes from outside the graph" | `admission` | Remove `admission` |
| "a source with `admission` has exactly one output port; kind `…` has …" | `admission` | Remove `admission` |
| "`…` does not support required capability …; `defaults.pipeRequirements`, or a port of the connection, requires it" | the input | Choose a pipe that provides it, or relax `defaults.pipeRequirements` |

### Bootstrap

| Message | Location | Fix |
|---|---|---|
| "a source has no inputs: its `bootstrap` is absent or names a provider" | `bootstrap` | Remove it, or name a provider |
| "kind `…` has no bootstrap input port, so it takes no bootstrap provider" | `bootstrap` | Remove it |
| "… requires bootstrap provider `…`; `…` is declared under `…`, not `bootstrapProviders`: name a declared bootstrap provider, or declare `…` under `bootstrapProviders`" | `bootstrap.provider` | Follow the message |
| "`…` has no single bootstrap output port" | `bootstrap.provider` | The provider's kind cannot serve here |
| "with a bootstrap provider the inputs are not asked for starting state" | `inputs[i].initialState` | Remove `initialState` |
| "`…` requires `startingState` of `…`; `…` gives no starting state on this output: remove `initialState: true`, or read a producer that gives starting state" | `inputs[i].initialState` | Follow the message |
| "`…` requires `startingState` of `…`; `…` relays its input's starting state, but …: remove `initialState: true`, or connect `…` to a producer that gives starting state" | `inputs[i].initialState` | The relay's input reads nothing, reads a producer that gives none, or reads its own output; follow the message |

### Stores and providers

| Message | Location | Fix |
|---|---|---|
| "invalid name: …" | the entry | Use a valid name |
| "a store, secret store or identity provider name contains no `/`" | the entry | Rename it |
| "`memory` is reserved: it is the store that always exists" | `stateStores.memory` | Rename the entry, or remove it and use `memory` |
| "`…` is also declared under …; store, secret store and identity provider names are unique across the three sections" | the entry | Rename one |
| "kind `…` is not a registered … provider" | `kind` | Register the provider with the host (`with_provider_registry`), or fix the kind |
| "kind `…` has several registered versions (…); write `version`" / "kind `…` has no registered version `…`" | `version` | As for components |
| "an application provider has no factory, so it takes no `version`" / "an application provider takes no `config`; the program builds it" | `version`, `config` | Remove it |
| "the program builds an application store, so DrasiLib cannot give it a temporary location" | `temporary` | Remove it |
| "a memory store has no factory version" / "a memory store has no location, so it takes no `temporary`" | `version`, `temporary` | Remove it |
| "unknown setting; a memory store's one setting is `enableArchive`" / "enableArchive is `true` or `false`" | `config.…` | Fix the setting |
| "kind `…` marks no location setting (x-drasi-location), so its store cannot be temporary" | `temporary` | Remove `temporary` |
| "`…` is the location of a temporary store, which DrasiLib fills from the instance's temporary directory; remove it, or make the store not temporary" | `config.…` | Follow the message |
| "… requires store `…`; this definition declares no store `…` under `stateStores`: declare it there, or name a declared store or `memory`, which always exists" | `stateStore` and other store fields | Follow the message |
| "… requires identity provider `…`; this definition declares no identity provider `…` under `identityProviders`: declare it there, or name a declared identity provider" | `identity` | Follow the message |

### References and parameters

| Message | Location | Fix |
|---|---|---|
| "a reference inside a longer string is allowed only for a parameter; write `${env:NAME}` or `${secret:NAME}` as the whole value, or `$${` for a literal `${`" | the setting | Make the reference the whole value |
| "a reference is the whole value here; only a string setting takes a reference inside a longer string" | the setting | Make the reference the whole value |
| "references are allowed only inside a `config` block and in settings; this field is structural" / "`${…}` is allowed only inside a `config` block" | the field | Write a literal, or move the secret into `config` |
| "`${env:…}` names no environment variable" / "`${secret:…}` names no secret" | the setting | Write the name |
| "only `${env:NAME:-default}` takes a default" | the setting | Remove the default |
| "a secret setting cannot take a reference with a default; write `${env:NAME}` or `${secret:NAME}`" | the setting | Remove the default |
| "this setting is secret: write `${secret:NAME}` or `${env:NAME}`; a literal or a parameter is refused" | the setting | Use a secret or environment reference |
| "a parameter cannot fill a secret setting; write `${secret:NAME}` or `${env:NAME}`" | the setting | As above |
| "`${secret:…}` requires `secrets`; the definition declares no secret store: declare one under `secretStores`" | the setting | Declare a secret store |
| "`${secret:…}` is ambiguous: the definition declares several secret stores (…); write `${secret:<store>/…}`" | the setting | Name the store |
| "this reference requires secret store `…`; this definition declares no secret store `…` under `secretStores`: declare it there, or name a declared secret store" | the setting | Follow the message |
| "secret store `…` cannot read a secret from itself" | the secret store's `config` | Read the secret from another store or the environment |
| "`${definition:…}` is filled only when a definition is read from a file" / "${definition:dir} needs a definition read from a file" | the setting | Load the definition from a file, or write the path |
| "unknown placeholder ${definition:…}" / "unterminated placeholder in …" | the setting | Use `${definition:dir}` |
| "`…`: the environment variable … is unset" | the setting | Set the variable, or add `:-default` |
| "`…`: the environment variable … does not hold JSON" | the setting | Fix the variable's value |
| "`…`: resolves to …, which the setting does not take: …" | the setting | Give a value of the setting's type |
| "`…`: resolves to …; it is at least 1" | the setting | Give a positive value |
| "a parameter name is not empty and has no whitespace, control characters, `$`, `{` or `}`" | `parameters.…` | Rename the parameter |
| "env names an environment variable: not empty, without `=`, whitespace or control characters" | `parameters.….env` | Fix the variable name |
| "parameter … is not declared under parameters" | the reference | Declare it |
| "parameter … has no value: none is given for this run, the environment variable … is unset and it has no default" | the reference | Give a value (`with_parameters`), set the variable, or add `default` |
| "a value was given for a parameter the configuration does not declare" | the start | Remove the value, or declare the parameter |
| "parameter … is a map or list and cannot be part of a longer string" | the setting | Use the parameter as the whole value |

### Plugin settings

| Message | Location | Fix |
|---|---|---|
| A schema violation, with the plugin's message | `config.…` | Fix the setting as the plugin's schema says |
| The plugin's own refusal from `declare`, with its message | `config.<the setting it names>`, or `config` | Fix the setting the plugin names |
| "`…` is a derived setting (`…`): DrasiLib fills it in from the graph, and an author never writes it" | `config.…` | Remove it |
| "`…` declares no record namespace: it has no factory to declare one" / "kind `…` declares no record namespace for its port `…`, so `…` cannot be named here" / "`…` passes on the namespace each record arrives with, so the namespace of its records cannot be named" | `config.…` | Name a producer whose records carry a namespace it declares |
| "the component's ports changed when DrasiLib added its derived settings; a plugin's ports cannot depend on a derived setting" | the component | A defect of the plugin |
| "an application component has one input port, so its inputs must carry one record schema" | `inputs` | Read producers of one record schema |
| "the kind's declaration is defective: …" | `kind` | A defect of the plugin |

### Isolation

| Message | Location | Fix |
|---|---|---|
| "an isolation group's name is 1 to 64 ASCII letters, digits, `-` or `_`" | `isolation` | Rename the group |
| "`…` requires this process; it is an application component, an object of this program, and `isolation` runs it in another process: remove `isolation`, or give `…` a plugin kind" | `isolation` | Follow the message |
| "a host's own component runs in the instance itself, never in an isolation group" | `isolation` | Remove it |
| "an isolated component connects through bridges, and kind `…` is not registered" | `isolation` | Register the bridge plugin |
| "`…` runs in another instance, and a control input does not cross an isolation boundary" | `controlInputs[i]` | Put both in one instance |
| "bootstrap provider `…` runs in another instance; a source and its provider run in one instance" | `bootstrap` | Put both in one instance |
| "`…` runs in another instance, and current output is not read across an isolation boundary" | `snapshots.outputs[i]` | Put both in one instance |
| "`…` runs in … and `…` in …, so this input reads through a volatile bridge; a durable `qos` or `retained` pipe across an isolation boundary is not available" | `inputs[i].pipe` | Use a volatile pipe, or put both in one instance |
| "…; `…` keeps what it accepts in its admission journal, which its subscribers read in its own instance" | `inputs[i]` | Put the subscriber in the source's instance |
| "`…` passes on the namespaces of its inputs and has none, so the bridge of this input has no namespace to carry" | `inputs[i]` | Read a producer that declares a record namespace |
| "the `…` bridge of this input is refused: …" | `inputs[i]` | Follow the bridge's message |

### Transaction steps

For a component whose `config` holds steps (`x-drasi-nested: steps`, the
[transaction model](transaction-model.md)).

| Message | Location | Fix |
|---|---|---|
| "a list of steps, each with a `name` and a `kind` and optionally a `version`, an `id` and a `config`: …" | `config.steps` | Fix the list |
| "a transaction runs at least one step" | `config.steps` | Add a step |
| "a step's name is not empty" / "steps[…] is also named `…`; step names are unique in the list" | the step | Rename it |
| "step `…`: kind `…` cannot take part in a transaction; a step is the built-in `drasi.continuous-model/transactional-middleware` or a plugin continuous model whose factory declares it transactional" | the step | Use a transactional kind |
| "two steps have the ID …" | the step | Remove one `id` |
| "step `…`: a step takes one input and gives one output, and kind `…` described other ports" | the step | Use a one-in, one-out kind |
| "step `…` does not take what step `…` gives: …" | the step | Reorder or change the steps |

### Recovery

| Message | Location | Fix |
|---|---|---|
| "`…` has no data input, so only `acceptance` applies to it" | `recovery` | Ask only for `acceptance` |
| "`committedProcessing` requires `atomicCommit` of the component itself; with `publication: nonAtomic` it publishes its output outside the commit of its state" | `recovery.guarantees[i]` | Remove `publication: nonAtomic` |
| "`committedProcessing` that survives `processRestart` requires `persistence` of the store of `…`; store `…` provides none" | `recovery` | Put the component on a durable store |
| "the `recovery` of `…` … requires `persistence` and `replay` of this connection; …" (a `broadcast` pipe, `retention: pruneOldest`, `gapPolicy: skipWithNotification`, or a volatile store) | `inputs[i]` on the path | Use a `qos` or `retained` pipe on a durable store with `retention: backpressure` and `gapPolicy: strict` |
| "`publication` of `…` … requires `persistence` and `replay` of each reader's connection: a `qos` or `retained` pipe that keeps it; …" | the reader's input | As above |
| "`externalEffects` requires `exactlyOnceDelivery` of the component's destination; no component on this path declares it" | `recovery.guarantees[i]` | Remove the guarantee |

## Compatibility refusals

The configuration check matches the whole proposed state, in three
dimensions; see [When checks run](capabilities.md#when-checks-run). Each
refusal is at the field that asks.

| Message | Location | Fix |
|---|---|---|
| "`…` requires `…` of `…`; `…` provides …" with a remedy: "give `…` `admission` or a persistent output, read it through a persistent lossless `qos` pipe, or keep `…` on a volatile store" (restartable output); "put `…` on a persistent store, or set `deliveryGuarantee: atLeastOnce`" (exactly-once delivery); "read a producer whose output carries an identity" (output identity); "remove `publication: nonAtomic` from `…`, or ask for a weaker guarantee" (atomic commit) | `inputs[i]` | Follow the remedy |
| "`…` requires `…` of its connection to `…`; the connection's pipe does not provide it: choose a pipe that provides `…`" | `inputs[i]` | Choose such a pipe |
| "`…` cannot read `…`: …" | `inputs[i]` | Follow the reason |
| "`…` requires `atomicCommit` along its recovery path; `…`, which it reads through this input, publishes outside its commit: remove `publication: nonAtomic`, or ask for a weaker guarantee" | `inputs[i]` | Follow the message |
| "`…` keeps its output in persistent state until each subscriber acknowledges it, and requires `persistence` of this connection; the connection provides none: read it through a `qos` pipe on a store that provides `persistence`, with `retention: backpressure`" | `inputs[i]` | Follow the message |
| "`recovery` keeps the channel's replay receipts and requires `persistence` of its store; the store provides none: name a store that provides `persistence`" | `pipe.recovery` | Follow the message |
| "`recovery` receives `…`'s outputs again after a restart by their identity and requires `outputIdentity(durable)` of `…`; `…` provides …: remove `recovery`, or read a producer whose output identity is durable" | `pipe.recovery` | Follow the message |
| "`…` requires `persistence` of its delivery tracking / its admission journal / its `…`; store `…` provides none: name a store that provides `persistence`" | `delivery`, `admission.stateStore`, `stateStore` | Name a durable store |
| "`…` requires `indexedState` / `keyValueState` of its `…` [M1.h]; store `…` provides …: name a store that provides `…`" | The slot's `stateStore`, `inputs[i].pipe.stateStore`, `admission.stateStore`, or the component | Supply the missing service. M1.h checks each slot requirement separately; see the [slot mapping](capabilities.md#state-store-services-and-slot-requirements) |
| "`…` requires its starting state of `…`; `…` does not match it: …: name a bootstrap provider that pairs with `…`, or remove its `bootstrap`" | `bootstrap` | Follow the message |
| "`…` keeps data in `…`, which provides `persistence`, and requires `stableComponentIds`; the configuration store is in memory and predictable component IDs are off: configure a persistent configuration store, turn on predictable component IDs, give `…` an `id`, or keep `…` on a store without persistence" (also for "keeps external state keyed by its ID") | `stateStore` or the component | Follow the message |
| "persistent configuration requires reconstructible components; `…` is an object the program built, which the configuration cannot build again" | the component | Use a plugin kind or a `kind: drasi.<role>/application` component, or a memory configuration store |
| "`…` requires `secrets`; this definition declares no secret store: declare one under `secretStores`" (in an isolation group: "isolation group `…` sees no secret store") | the setting | Declare a secret store |
| "`…` requires `identity`; this definition declares no identity provider: declare one under `identityProviders`" | `identity` | Declare one |
| "a temporary store requires `temporaryStorage` of the instance; the program gave no temporary directory: give one (`DrasiLibBuilder::with_temporary_directory`), or name a store that is not temporary" | `temporary` | Follow the message |
| "`…` runs in a child instance and requires `…`; this host does not run child instances" | `isolation` | Give the builder an isolation host (`with_isolation_host`) |
| "kind `…` always requires `…` of its scope; …" | `kind` | Provide the capability, as the reason says |
| "`…` requires the secret store this reference names; this definition declares no such store: declare it under `secretStores`, or remove the reference" | the setting | Follow the message |
| "the activation wait graph has a cycle: …; none of them would start: remove the explicit `activation: requiresRunning`, or `waitForSubscribers`" | the `activation` that closes it, else `waitForSubscribers` | Follow the message |
| "with … as resolved now: …" (a prefix) | as for the message | The refusal depends on a reference's current value: change the value or the configuration |

At binding the same mismatches are reported on the subscriber as
`GraphError::Incompatible` ("component … is incompatible: …: …"), with an
`Incompatibility` cause such as "the input requires `…` of the producer's
output, which provides …", "the connected output cannot supply the requested
initial state", "slot '…' requires `…` of its bound resource, which does not
provide it", a bootstrap pairing mismatch, or "the subscriber keeps its
progress, but its producer can neither re-read its live stream nor catch it up
from history through this subscriber's bootstrap edge". The edge stays unbound
and the rest of the graph runs; the failure clears once either side changes.

## Apply refusals

`apply_definition`, `preview_definition`, `apply_host_change` and
`make_values_permanent` return `DrasiError::InvalidConfig` carrying the
`DefinitionError`, or an error carrying a `ManagementError`.

| Message | Location | Fix |
|---|---|---|
| "the definition is for instance `…`, and this instance is `…`" | `instance.id` | Apply it to its instance, or fix `instance.id` |
| "allowExternalComponentIds cannot change after the instance is seeded; it is …" | `instance.allowExternalComponentIds` | Write the stored value |
| "`instance` describes the whole instance: a merge may write it only as the instance has it; apply the whole definition to change it" (also `defaults`) | `instance`, `defaults` | Apply with `ApplyMode::Replace` |
| "component … is kind `…`; a component's kind cannot change in place, so remove `id` to replace it" | `kind` | Remove `id` to replace the component |
| "component … runs in …; moving a component to another instance deletes it and creates a new one, so remove `id` to move it" | `isolation` | Remove `id` |
| "`…` is the name of component …, which the merge keeps; a name belongs to one component" | the component | Rename one |
| "component `…` is version … of kind `…`; a component's version cannot change in place" | `version` | Remove the component and add it again |
| "application component `…` cannot change in place, only be renamed; the `replace` directive builds it again" | the component | Rename only, or use the `replace` directive |
| "component `…` has an incomplete accepted update (operation …); it can be updated again once that update completes" | the component | Wait for the update to complete |
| "component `…` binds its own inputs, which cannot change while it is built; the `replace` directive recreates it with its new inputs" | the component | Add the `replace` directive |
| "`replace` names `…`, which is not a component of the configuration the request produces" (also `restart`) | `directives[i]` | Name a component the request keeps |
| "`retire`: the request retires no recovery domain; retiring one needs a stopped instance and a request that removes the whole domain" | the request | Stop the instance and remove the whole domain |
| "making values permanent removes parameter declarations nothing uses any more, which a merge never does; use ApplyMode::Replace" | the request | Use `ApplyMode::Replace` |
| "parameter `…` is not declared" / "no environment reference to `…` outside a secret setting is stored; a secret is never made permanent" | the selection | Select a stored reference |
| "the instance already has a component named `…`; an addition is a new component" / "the request adds two components named `…`" | the request | Rename, or edit the existing component |
| "configuration revision conflict: expected …, current …" (`ManagementError::RevisionConflict`) | the request | Read the current revision and apply again |
| "request ID was already used for a different desired configuration" (`RequestConflict`) | the request | Use a new request ID |
| "configuration request has expired; inspect current configuration before creating a new request" (`RequestExpired`) | the request | Inspect, then send a new request |
| "configuration state could not be confirmed; reconcile before reading authoritative desired state" (`ConfigurationUnconfirmed`) | the request | Retry after the instance reconciles |
| "instance … already has a configuration owner" (`AlreadyOwned`) | `build` | Another instance holds this instance's configuration; stop it |

A host's change (`apply_host_change`) also refuses: "`…` is not a host of
this instance; the program declares its hosts with `with_host_owner`",
"`…` describes the author's instance; a host's change cannot write it",
"`…` is not a component, store or provider of host `…`", "`…` belongs to …",
and a removal of a component that another still reads.

## Start refusals

`DrasiLibBuilder::build` and `DrasiLib::start` match the stored configuration
again with this run's values and this process's facts.

| Message | Where | Fix |
|---|---|---|
| "the configuration's references do not resolve for this start", with the `DefinitionError` | the start | Set the variables and parameters it names |
| "this start resolves new values for … (`…`), and the change they make is refused" | the start | Restore the earlier values, or apply the change explicitly (with `retire` when it changes a recovery domain) |
| "`…` requires an application component of the program; the program supplies no constructor for `…`: supply one (`DrasiLibBuilder::with_application_component`), or remove `…`" | the start | Supply the constructor |
| "the program supplies a constructor for application component `…`; the configuration declares no application component `…`: declare it, or remove the constructor" | the start | Follow the message |
| "store `…` requires a store of the program; the program supplies no store `…`: supply one (`DrasiLibBuilder::with_state_store`, or the host's resolver), or remove `…`" | the start | Supply the store |
| "store … is temporary and needs the instance's temporary directory, which the program did not give (`with_temporary_directory`)" | the start | Give a temporary directory |
| "the configuration runs components in isolation groups (…), and this host cannot run child instances" | the start | Give an isolation host |
| "isolated components need the instance's temporary directory" | the start | Give a temporary directory |
| "bridge socket path … is longer than … bytes; give the instance a shorter temporary directory" | the start | Use a shorter temporary directory |
| "component … will not be created: …" | that component | The component's configuration fails a check with this run's values; fix the value it names. The rest of the instance starts |
| "persistent instances restore authoritative definitions; add reconstructible components through apply_desired_state instead of preconstructed builder objects" | `build` | Remove builder components, or use a memory configuration store |

## Export refusals

`DrasiLib::export_definition` and `drasi_lib::definition::export` return
`ExportRefused`, listing each item a definition cannot say:

| Item | Cause |
|---|---|
| "resource `…` is a custom `…` entry, which no definition can produce" | The configuration was written through the low-level API |
| "resource `…` has no recorded origin, so no definition says what generates it" | As above |
| "the connection … uses an external pipe, an object the program supplied" | As above |
| "the connection … waits for an endpoint the configuration does not declare" | As above |
| "component `…` is an object the program supplied, which has no kind" | A preconstructed component |
| "component `…`: kind `…` version `…` is not registered, so its settings cannot be read" | Register the kind with this host |
| "… at `…` holds a literal in a secret setting, which a definition never writes" | A secret stored as a literal through the low-level API |
| "… at `…` names component …, which the configuration does not have" | An ID that names no component |
| "… at `…` refers to resource `…`, which is not a declared secret store" / "…, which resolves no environment variable" | A reference to a resource the definition cannot name |
| "… at `…` holds the namespace `…`, which no component's records carry" | A namespace that names no output |

## Runtime failures

### Activation timeout

A component that does not finish activating (input binding, start and output
binding) within `activationTimeoutMs` (default 300000) fails with
`ComponentInterrupted`: "component … generation … operation … was interrupted
during … (activation timeout); its generation is quarantined". Interrupted
work has no rollback proof: cleanup may release the generation's resources,
and only a replacement builds the component again. A component that waits
for a producer that never starts can show only this timeout: inspect its
producers' status and what it is `waiting_for`. Other lifecycle deadlines report
`LifecycleTimeoutError`: "… for '…' exceeded … while … (accepted=…); inspect
current state and retry cleanup for unfinished work". See
[Lifecycle deadlines](settings.md#lifecycle-deadlines).

### Startup

| Error | Meaning |
|---|---|
| `PartialStartError` | The start was accepted but some requested components failed; the instance runs. Inspect the component failures, then stop before retrying |
| `GraphError::StartupIncomplete`: "no selected component could be activated; inspect the per-component startup report" | A component handle's `start` found the component blocked, for example on a stopped producer it requires running. It starts when the producer starts |
| "instance '…' startup superseded by stop or shutdown" | A stop or shutdown overtook the start |

### Plugin load refusals

Returned as `HostError` with `kind()` `Load` by `PluginLoader::load_all`,
`load_plugin_from_path` and `PluginLibrary::from_definition`.

| Message | Fix |
|---|---|
| "unsupported plugin ABI: … does not export the Drasi plugin ABI …" | Build the plugin against this host's plugin ABI. Before 1.0 a host accepts only its own major and minor ABI version |
| "unsupported plugin ABI version: host=…, plugin=… (requires the same major and minor before 1.0, then the same major and an older or equal minor)" | As above (registry resolution) |
| "plugin target mismatch: expected …, got …" | Build the plugin for this platform |
| "plugin metadata symbol is missing" / "plugin entry symbol is missing" / "library does not export the … table" / "incomplete plugin table" | The library was not built with `export_plugin!` and its `dynamic-plugin` feature |
| "plugin has no component, bootstrap or provider factories" | The plugin registers nothing |
| "duplicate bootstrap factory" / "duplicate provider factory …" | The plugin registers a kind twice |
| "factory … does not describe configuration field …" | Every configuration field needs a description |
| "factory … declares an invalid configuration" / "factory … publishes a configuration in its metadata that differs from its declared configuration" / "factory … is inconsistent with its declaration" | A defect of the plugin's metadata |
| "factory does not declare source progress" (also source admission, output snapshot reads, on-demand credentials, component state) | The plugin uses a host service it does not declare |
| "… is … but its implementation is …" (activation credentials, bootstrap coordination, owned-state inventory) | A declared capability needs its implementation |
| "an owned-state inventory requires erases_owned_state: pruning erases what deletion erases" | Declare `erases_owned_state` |
| "kind … declares a claim outside its lists" / "kind … declares a relay it does not project" / "kind … declares fingerprints of version … but its fingerprint version is …" / "kind … declares an inconsistent instance" | A defect of the plugin's capability declarations; see [Capabilities](capabilities.md#a-kinds-four-lists) |
| "provider factory … declares category … but implements …" | A defect of the provider plugin |
| "plugin requests … I/O workers; at most … are supported" | Request fewer I/O workers |

### Clock regression

A producer's output positions are ordered by `(incarnation, sequence)`, where
the graph assigns each output's incarnation from the clock. A live producer
whose incarnation is lower than one already recorded from it is refused:
"producer incarnation … is below incarnation … already recorded from it: the
producer's clock went back" (`PositionError::ClockRegression`). The system
clock moved backward across a restart; correct the clock. A lower incarnation
resent from a journal is a duplicate, not a regression.

### Admission full

A source with `admission` never drops an accepted write: a submission that
finds the journal full waits until its deadline and is then refused, without
using up its sequence number.

| Source | Response |
|---|---|
| `drasi.source/http` | HTTP 429 with `Retry-After` (a full journal or busy source); 503 when the source is closed or its acceptance is unknown |
| `drasi.source/grpc` | error kind `CapacityExhausted` |
| network admission, any transport | "the journal had no capacity before the request deadline; retry the same session, sequence and event later" |
| `SourceAdmission::admit` | an error once the caller's deadline passes |

Retry the same session, sequence and event; the journal keeps receipts so a
retried write is not added twice.

### Other graph errors

`GraphError` is returned by graph and component-handle operations. The ones a
user commonly sees:

| Variant | Message |
|---|---|
| `Incompatible` | "component … is incompatible: …: …" (see [Compatibility refusals](#compatibility-refusals)) |
| `Creation` | "component … construction failed: …" |
| `ExternalComponentId` | "externally assigned component UUID … is not permitted; create the component through DrasiLib or enable allowExternalComponentIds when constructing the instance" |
| `DuplicateComponentId`, `DuplicateComponentName` | "component UUID already belongs to …", "component name already belongs to …" |
| `OperationInProgress` | "a conflicting component lifecycle operation is still in progress" |
| `ReconciliationTimeout` | "reconciliation did not reach its processing or cleanup boundary before the deadline" |
| `CreationStopped` | "component … was stopped before its construction completed; start it to retry construction" |
| `StaleRevision`, `StalePreview` | "graph revision changed: …", "reconciliation impact changed at revision …; obtain a new preview" |
| `ControllerClosed` | "the graph controller is closed" |
