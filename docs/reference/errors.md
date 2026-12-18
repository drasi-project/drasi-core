# Errors and refusals

What DrasiLib reports when a definition, an apply or a start is refused, and
the failures a running instance reports. Each entry gives where the problem
is reported, what the message means and how to fix it. Messages are quoted
with `…` for the parts that name your components, settings and values. A
refusal by one of the [compatibility rules](#compatibility-rules) names the
rule in brackets, such as `[R3]` or `[M1.h]`, quoted `[…]` where the rule
varies.

The developer guide teaches diagnosis in
[Diagnose a real failure](../../lib/docs/developer-guide/README.md#diagnose-a-real-failure)
and [Preserve errors across cleanup](../../lib/docs/developer-guide/README.md#preserve-errors-across-cleanup).

## Contents

- [Error types](#error-types)
  - [Failure kinds](#failure-kinds)
  - [Compatibility rules](#compatibility-rules)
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
- [Query refusals](#query-refusals)
- [Apply refusals](#apply-refusals)
- [Start refusals](#start-refusals)
- [Export refusals](#export-refusals)
- [Configuration store failures](#configuration-store-failures)
- [Runtime failures](#runtime-failures)

## Error types

**`DrasiError`** is the public error of every `DrasiLib` operation
(`drasi_lib::error::Result`). Match `error.classification()`, not the outer
variant: an error that keeps its underlying cause is `Internal` with the
category attached, and `error.downcast_ref::<T>()` reaches a typed cause.
Format an error with `{:#}` to see its whole chain. A `ClassifiedError` or
`LifecycleError` displays as the error it wraps and keeps it as its source,
so `{:#}` shows that message twice; `drasi_contracts::ErrorChain(&error)`
renders the chain as `{:#}` does but skips a cause whose message equals the
one before it. The plugin SDK renders each error a plugin returns across the
plugin interface this way.

| Kind | Message | Meaning |
|---|---|---|
| `ComponentNotFound { role, subject }` | "… '…' not found" | No component has the requested name or ID |
| `AlreadyExists { role, subject }` | "… '…' already exists" | A component with that name or ID exists |
| `InvalidConfig { message }` | "Invalid configuration: …" | The supplied configuration is refused. A refused definition request carries its `DefinitionError` as the cause |
| `InvalidState { message }` | "Invalid state: …" | The operation is not valid in the current state |
| `Validation { message }` | "Validation failed: …" | An input is invalid: for example a declared query's malformed inputs (from `add_continuous_model`, which keeps the declaration error as the cause), a default state store that names no registered store, or a component others depend on, which `can_remove_component_by_name` and `can_remove_component_by_id` refuse ("Cannot remove '…': depended on by: …") |
| `OperationFailed { role, subject, operation, reason }` | "Failed to … … '…': …" | A component operation (start, stop, remove and others) failed |
| `Internal(anyhow::Error)` | the cause's chain | An underlying error, kept whole |

A removal of a component others depend on fails with "Depended on by: …":
`remove_component` returns it as `Internal`, and `remove_source_by_id`,
`remove_continuous_model_by_id` and `remove_reaction_by_id` (and their
`_by_name` forms) as `OperationFailed` ("Failed to remove … '…': Depended on
by: …"), with the error as the cause.

Typed causes found with `downcast_ref`:

| Type | Message | Meaning |
|---|---|---|
| `DefinitionError` | "invalid graph definition: …", or "invalid graph definition (… problems)" followed by one line per problem | Every problem of a definition, each a `DefinitionIssue` with a `location` (`continuousModels.late-orders.config.query`, `reactions.notify.inputs[1].as`; empty for the document), a `message`, and the `rule` a compatibility refusal names (`M1.a`, `R1`). A load or compile reports every problem it finds |
| `ExportRefused` | "the stored configuration cannot be exported as a definition: …", its items joined by `; ` | What the stored state holds that a definition cannot say; see [Export refusals](#export-refusals) |
| `PartialStartError` | "instance startup was partial; inspect component failures and stop before restarting: …" | A start was accepted but not every requested component became available. The instance stays running; stop it before retrying `start` |
| `OperationFailures` | "…: …; …" (its message, then each cause) | Keeps every cause of a multi-part failure in `failures()`; its source chain follows only the first |
| `ComponentNotFoundError` | "… not found: …" | A lookup by UUID found nothing |
| `ManagementError` | see [Configuration store failures](#configuration-store-failures) | A revision, request or store conflict of the configuration store |
| `UnsupportedDesiredInstanceVersion` | "unsupported desired instance version …; this release reads version 3. …" | A stored desired configuration in another format; see [Configuration store failures](#configuration-store-failures) |
| `UnsupportedResourceEntry` | "this resolver does not resolve resource entries of kind `…`", or "resource entry kind `…` is resolved by DrasiLib, not by a host resolver" | A resource resolver refused an entry kind (`drasi_lib::management`) |
| `GraphError` | see [Runtime failures](#runtime-failures) | A graph or component-handle operation failed |
| `LifecycleTimeoutError` | "… for '…' exceeded … while … (accepted=…); inspect current state and retry cleanup for unfinished work" | A lifecycle deadline expired; see [Activation timeout](#activation-timeout) |
| `ComponentInterrupted` | "component … generation … operation … was interrupted during … (…); its generation is quarantined" | Interrupted mutable work; only a replacement builds the component again |
| `LifecycleReportError` | "activation failed: …", "stop failed: …", "one or more components failed (committed=…, revision=…); inspect graph observations" | A lifecycle operation over several members (`drasi_lib::graph`), with every member's outcome |
| `ConfigurationRefusal` | "…: …" (the setting, then the reason) | A factory's refusal of one setting, or of the whole configuration (`field` is `None`); see [Plugin settings](#plugin-settings) |
| `ClassifiedError` | its source's message | A failure with an explicit [failure kind](#failure-kinds) |

### Failure kinds

A component's failure carries one `drasi_contracts::FailureKind` across the
plugin interface. Lifecycle errors, reaction delivery failures
(`DeliveryFailure`), source failures (`SourceFailure`) and transport errors
are views of it. `drasi_contracts::failure_kind(&error)` reads a kind from an
error chain: the first explicit kind wins; without one, a transport failure
is `transient` (an I/O error of any kind except `PermissionDenied`,
`InvalidInput`, `InvalidData` and `Unsupported`, or a tokio timeout); any
other error is unclassified (`None`). `failure_kind` also reads a
`drasi_contracts::CredentialError`, the error of an on-demand credential
request, by its `CredentialErrorKind`: `NotFound`, `Denied` and `Invalid` are
`authentication`; `Busy` and `Unavailable` are `transient`; `Closed` and
`Failed` give no kind.

| Kind | Meaning | Retried on the same owner |
|---|---|---|
| `transient` | A later attempt may succeed: a lost connection, a timeout, contention, a busy destination | yes |
| `permanent` | Retrying cannot succeed for this input or activation | no |
| `configuration` | The configuration is invalid or does not fit the external system; an operator must change it | no |
| `authentication` | Credentials are missing, refused or expired | no |
| `resetRequired` | Retained state does not match its source or configuration and must be reset or explicitly recovered | no |
| `unsupported` | The component or the external system does not support the operation or configuration | no |
| `cancelled` | The operation was cancelled; the owner is retained | yes |

`FailureKind::is_retryable` is true for `transient` and `cancelled`; see the
[glossary](../glossary.md#failures).

Plugin and in-process failures are classified by different code, so the same
error can be retried on one path and not on the other:

- **From a plugin**, the plugin SDK classifies the error with `failure_kind`
  inside the plugin. An unclassified error from a lifecycle hook becomes
  `permanent`; one from any other operation is reported without a kind and is
  not retried. The Host restores the kind as a typed cause: a
  `LifecycleError` from a lifecycle hook, else a `ClassifiedError`
  (`kind()`, `source_error()`), or a `DeliveryFailure` for a reaction's
  classified delivery. An operation other than a lifecycle hook is retried
  only when the plugin reports a retryable failed status, so a `cancelled`
  one is not retried.
- **In-process**, the graph classifies a component's error with
  `operation_failure_disposition` (internal to drasi-lib). A panic or an
  interruption anywhere in the chain is terminal. Otherwise the outermost
  cause it recognizes decides: an explicit `LifecycleError` or
  `ClassifiedError` kind, or one of its own rules for graph, pipe, index,
  query and I/O errors. Any other error is terminal. It does not call
  `failure_kind`.

Both paths retry an I/O error of kind `Interrupted`, `WouldBlock`,
`TimedOut`, `ConnectionRefused`, `ConnectionReset`, `ConnectionAborted`,
`NotConnected`, `BrokenPipe` or `AddrInUse`. They differ for these errors
when the chain has no `LifecycleError` or `ClassifiedError`:

| Error | In-process | From a plugin |
|---|---|---|
| Any other I/O error except `PermissionDenied`, `InvalidInput`, `InvalidData` and `Unsupported`, such as `UnexpectedEof`, `WriteZero`, `NotFound` or `Other` | terminal | retried (`transient`) |
| A tokio `Elapsed` timeout, or `WorkerCleanupError::TimedOut` | terminal | retried (`transient`) |
| `IndexError::IoError`, `IndexError::ConnectionFailed`, `PipeError::CapacityExhausted` or `QueryExecutionError::OperationInProgress` | retried | not retried: `failure_kind` has no rule for them |

A failed starting-state read keeps its kind on its way to the subscriber,
across each plugin and bootstrap-session boundary: a provider that cannot
reach its database (`ConnectionRefused`) fails the subscriber's start
`transient`, and reconciliation starts it again, while one that is refused
access (`PermissionDenied`) fails it `authentication`, which is not retried.

When a producer must reset its output at start, its subscribers decide the
outcome. Reconciliation retries a component whose start failed with a kind it
retries, and starts it as it was asked to run:

| Message | Kind | What happens |
|---|---|---|
| "cannot replace output '…' until its reader … is rebuilt to read the new starting state at '…'" | `transient` | Each reader holding the old starting state keeps nothing durable; reconciliation rebuilds those readers and retries the producer, and they read the new starting state |
| "cannot replace output '…': … keeps state built from it at '…'; rebuild or remove … before resetting this producer" | `resetRequired` | A subscriber keeps state built from the output. Rebuild or remove that subscriber, then start the producer |
| "data edge … while subscribing: bootstrap live suffix exceeded its …-envelope or …-byte limit; the next start reads a new starting state" | `transient` | More live changes arrived before the subscriber's starting state was read than `bootstrapWindow` holds. The start fails without exposing a partial state; the next start captures the live changes again within the same limit and reads a new starting state. If it repeats, raise `bootstrapWindow` |

A reaction's failed delivery, in-process or from a plugin, is classified by
its `DeliveryFailure` class instead (`drasi_contracts::delivery_failure_class`).
A permanent or skipped class applies the reaction's `onPermanentFailure`. Any
other failed delivery is retried in place with backoff and no attempt limit,
including an error with an explicit `permanent`, `configuration` or
`authentication` kind but no class. A panic, an interruption, a closed or
broken plugin activation, or an in-process `LifecycleError` of a kind that is
not retried fails the node instead. The Host restores a plugin reaction's own
kind as a `ClassifiedError`, which the node does not read.

The Host also enforces a plugin delivery reaction's `onPermanentFailure`
([plugin interface](plugin-interface.md#host-services)). Each of these fails
the node terminally:

| Message | Cause |
|---|---|
| "a transactional delivery reaction supports only onPermanentFailure: stall" | A transactional delivery reaction declares `skip`; it fails when it is built |
| "delivery reaction could not settle this undeliverable operation as skipped; its delivery progress must be repaired before more input" | Under `skip`, a permanent failure the reaction did not settle and report as skipped |
| "delivery reaction settled a skip although it declares onPermanentFailure: stall" | Under `stall`, the reaction reported a skipped operation |

**Host SDK errors.** `drasi_host_sdk::HostError` has a `kind()`, a
`HostErrorKind`: `Load` (loading, validating or registering a plugin
library), `Registry` (resolving, listing, searching, downloading or verifying
a plugin in an OCI or local-directory registry, or parsing its reference),
`Fetch` (fetching a plugin file from a `file://` or HTTP location) and
`Lockfile` (reading, writing or hashing a plugin lockfile). Its text and
source chain are the cause's, and `downcast_ref` finds a typed cause.

### Compatibility rules

A configuration is matched against these rules (`drasi_contracts::Rule`)
when it is checked (see
[When checks run](capabilities.md#when-checks-run)); a refusal names its rule
in brackets, and `DefinitionIssue::rule` records it.

| Rule | What is required |
|---|---|
| `M1.a` | `restartableOutput` of each data input of a persistent component |
| `M1.b` | `outputIdentity` of a keyed input |
| `M1.c` | `exactlyOnceDelivery` of an exactly-once input's connection |
| `M1.d` | `startingState` of an input with `initialState: true` |
| `M1.e` | `atomicCommit` under `recovery: committedProcessing` |
| `M1.f` | `persistence` and `replay` of each connection on a recovery path |
| `M1.g` | `exactlyOnceDelivery` of a reaction under `recovery: externalEffects` |
| `M1.h` | `persistence`, `indexedState` and `keyValueState` of the resource bound to a slot |
| `M1.i` | `stableComponentIds` (and `configurationPersistence`) of the scope |
| `M1.j` | `reconstructible` of every component in the scope |
| `M1.k` | `secrets` of the scope |
| `M1.l` | `identity` of the scope |
| `M1.m` | `temporaryStorage` of the scope |
| `M1.n` | `childInstanceIsolation` of the scope |
| `M1.o` | `outputIdentity(durable)` of the producer whose `qos` channel keeps replay receipts (`recovery: {kind: replay}`) |
| `R1` | The activation wait graph has no cycle |
| `R2` | A bootstrap provider pairs with what it serves |
| `R3` | Every name resolves in scope |
| `R4` | The transport meets the transport requirements |
| `R5` | An admitted source is read only through its journal |
| `R6` | One `qos` channel: one setting, one owner per subscriber |
| `R7` | The plugin's own rules, which its `declare` applies (for a provider, also its `validate`) |

## Graph definition refusals

Returned by `GraphDefinitionExt::from_yaml` and `from_path` (loading) as a
`DefinitionError`; by `DrasiLibBuilder::build` for a seeding definition and
by `DrasiLib::normalize_definition` as `DrasiError::InvalidConfig`; and by
`apply_definition`, `preview_definition`, `apply_host_change` and
`make_values_permanent` as `DrasiError::InvalidConfig` ("the request is
refused"). Each `InvalidConfig` carries the `DefinitionError`. The format is
in [Graph definition format](graph-definition.md).

### Document

| Message | Location | Fix |
|---|---|---|
| "the document is not YAML: …" | the document | Fix the YAML syntax |
| "a graph definition is a map of sections" | the document | Write the sections as a YAML map |
| "unsupported format version …; this release reads version 1" | `version` | Write `version: 1` |
| "unknown key" | the key | Remove it, or fix its spelling; only `config` blocks take any key |
| A type error from the format's schema | the value | Write a value of the field's type |
| "cannot read …: …" | the document | `with_definition_file` or `from_path` could not read the file |
| "`…` takes no reference: it is part of the graph's shape, or a setting written literally" | the field | The loader found a reference where the format takes a literal, or in an `id`: write a literal; see [where references are allowed](graph-definition.md#values-and-references) |
| "`…` takes no reference: it is part of the graph's shape, so a change at start would rename, rewire or remove components; write its value" | the field | Write a literal |
| "the compiled graph is invalid: …" | the connection or component the problem names, else the document | The graph's own validation refused the compiled state; follow its reason |
| "`…` does not land where it was compiled; this is a defect in DrasiLib" | the reference's field | A defect of DrasiLib |

### Names, kinds and versions

| Message | Location | Fix |
|---|---|---|
| "invalid component name: …" | the component | Use a non-empty name without whitespace or control characters |
| "component `…` is also declared under …; component names are unique across all role sections" | the component | Rename one |
| "kind `…` is not written <publisher>.<role>/<name>, such as drasi.source/postgres-changes" | `kind` | Write the kind in the [identifier grammar](../identifiers.md#factory-kinds) |
| "kind `…` has the publisher `…`, which is not lowercase words of letters and digits joined by hyphens" / "kind `…` has the role `…`, which is not one of source, bootstrap-provider, continuous-model, reaction, service, state-store, secret-store or identity-provider" / "kind `…` has the name `…`, which is not lowercase words of letters and digits joined by hyphens" | `kind` | Fix that part of the kind |
| "kind `…` is a … kind; declare it under `…`" | `kind` | Move the entry to the section of the kind's role |
| "kind `…` is registered as a …; declare it under `…`" | `kind` | Move the entry to the section of the factory's role |
| "kind `…` is not registered" | `kind` | Register the plugin with the host, or fix the kind; there are no aliases |
| "kind `…` is internal: DrasiLib generates it and a definition cannot name it" | `kind` | Remove the component; DrasiLib generates it |
| "kind `…` has several registered versions (…); write `version`" | `kind` | Write the version to use |
| "kind `…` has no registered version `…`; registered: …" | `version` | Write a registered version, or omit it when only one is registered |
| "the factory of kind `…` described a component that disagrees with its registered identity" | `kind` | A defect of the plugin |
| "names beginning with `…` are reserved for the components host `…` adds; choose another name" | the component, store or provider | Rename it |
| "a component of host `…` is named with its prefix `…`" | the entry | In a host's change, name the entry with the owner's prefix |
| "`…` and `…` resolve to one component (…)" | `id` | Two entries write one `id`; remove one |
| "`…` and `…` resolve to one component (…): `…` names it by `id` and `…` by name" | the second entry | Two entries name one component, by `id` and by name; remove one |
| "the predictable ID of `…` is …, which `…` has; IDs are unique in an instance: give `…` an `id`, or remove the `id` `…` writes" | the component | Follow the message |
| "the instance has no component …; a new component with a chosen ID needs instance.allowExternalComponentIds" | `id` | Remove `id`, or allow external IDs (`allowExternalComponentIds: true` at seeding, or `with_allow_external_component_ids(true)`) |

### Component fields

| Message | Location | Fix |
|---|---|---|
| "an application component has no factory, so it takes no `version`" | `version` | Remove it |
| "an application component takes no `config`; a component that needs settings registers a factory with its own kind" | `config` | Remove it, or register a factory |
| "`…` requires an application component of the program [R3]; the program supplies no constructor for `…`: supply one (`DrasiLibBuilder::with_application_component`), or give `…` a plugin kind" | `kind` | Supply the constructor |
| "the program supplies a constructor for application component `…` [R3]; the definition declares no application component `…`: declare it, or remove the constructor" | the document | Follow the message |
| "`admission` applies only to a source" | `admission` | Remove it |
| "`delivery` applies only to a reaction" | `delivery` | Remove it |
| "`publication` applies to a plugin with indexed processing, not an application component" | `publication` | Remove it |
| "kind `…` takes no `publication`: it has no indexed processing" | `publication` | Remove it |
| "an application reaction says when it completes an input: `accepted` or `handled`" | `completion` | Add `completion` |
| "`completion` applies only to a reaction" / "`completion` applies to an application reaction; kind `…` declares its own" | `completion` | Remove it |
| "kind `…` has no delivery tracking" | `delivery` | Remove it |
| "kind `…` reads no current output" | `snapshots` | Remove it |
| "kind `…` takes no credentials" | `identity` | Remove it |
| "kind `…` keeps no state" | `stateStore` | Remove it |
| "kind `…` needs `delivery`" | the component | Add `delivery: {maxStreams, receiptsPerStream}` |
| "kind `…` needs `admission`" | the component | Add `admission` |
| "kind `…` requires `identity` [M1.l]; name an identity provider in `identity` or `defaults.identity`" | the component | Name an identity provider |
| "kind `…` requires `persistence` of its store [M1.h]; store `…` provides none: name a store that provides `persistence`" | `stateStore`, or the component | Name a durable store |
| "kind `…` needs its `…` slot bound, and this definition gives nothing for it" | the component | Give the field that binds the slot |
| "kind `…` has the dependency slot `…` (…), which a definition cannot bind; such a factory is used through the low-level API" | `kind` | Build the component through `drasi_lib::graph` instead |
| "kind `…` accepts no resource in its `…` slot" | `kind` | A defect of the plugin |
| The factory's check of the component's specification (its settings and bound slots), with its message | `kind` | Follow the message; otherwise a defect of the plugin |
| "kind `…` asks for its scheduled work on its input and has no primary input port: …" | `kind` | A defect of the plugin |
| "kind `…` needs ranked inputs, and a definition cannot generate the ranked queue its scheduled source needs" | `kind` | Build the component through `drasi_lib::graph` instead |
| "`waitForSubscribers` applies to a component with output ports; kind `…` has none" | `waitForSubscribers` | Remove it |
| "`…` is not a data output port of kind `…`" | `streams.…` | Name a data output port |
| "a component cannot be its own control input" | `controlInputs[i]` | Remove it |
| "… is at least 1" (`maxStreams`, `receiptsPerStream`, `maxReaders`, `capacity`, …) | the setting | Write a positive value |
| "`…` (kind `…`) has no data output port `…`" | `snapshots.outputs[i]` | Name a data output port |

### Inputs

| Message | Location | Fix |
|---|---|---|
| "kind `…` has no input port, so it reads no inputs" | `inputs` | Remove the inputs |
| "`…` is a …, which has no outputs to read" | `inputs[i]` or `inputs[i].from` | A reaction or service is not a producer |
| "`…` is a bootstrap provider, which is named only through `bootstrap`" | `inputs[i]` or `inputs[i].from` | Name it in `bootstrap: {provider: …}` |
| "… requires component `…` [R3]; this definition declares no component `…`: declare it, or name a component this definition declares" | `inputs[i]`, `inputs[i].from`, `controlInputs[i]`, `snapshots.outputs[i]`, `bootstrap.provider`, or a `config` position that names a component | Declare the producer, or fix the name |
| "`…` (kind `…`) has no data output port `…`" | `inputs[i]` or `inputs[i].port` | Name an existing port |
| "`…` (kind `…`) has no primary data output port; name the port" | `inputs[i]` | Use `name.port` or `port` |
| "kind `…` has no data input port `…`" / "kind `…` has no primary input port: …" | `inputs[i].toPort` / `inputs[i]` | Fix `toPort` |
| "inputs[…] already reads `…` port `…` into port `…`" | `inputs[i]` | Remove the duplicate |
| "kind `…` takes no input labels, so nothing would read `as`" | `inputs[i].as` | Remove `as` |
| "inputs[…] and inputs[…] both have the label `…`; give one a different `as`" | `inputs[i].as`, or the input | Make the labels unique |
| "kind `…` takes no per-input settings" | `inputs[i].config` | Remove the input's `config` |
| "`component` is derived from the input; an author never writes it" (also `port`) | `inputs[i].config.…` | Remove it |
| "`…` selects no input of `…`: a key is an input's label or the last dotted segment of one (labels: …)" | the key in `config` | Use a label of one of the inputs |

### Pipes and admission

| Message | Location | Fix |
|---|---|---|
| "`…` does not apply to a … pipe" | the pipe setting | Remove it, or choose the pipe kind that takes it |
| "a qos pipe names its `stateStore`" / "a retained pipe names its `stateStore`" | `pipe.stateStore` | Add `stateStore` |
| "a qos pipe names its `capacity`" / "a retained pipe names its `capacity`" | `pipe.capacity` | Add `capacity` |
| "capacity is at least 1" / "maxBytes is at least 1" / "maxEntryBytes is at least 1" / "a pipe capacity is at least 1" | the setting | Write a positive value |
| "replay recovery names its `receiptCapacity`, at least 1" | `pipe.recovery.receiptCapacity` | Add `receiptCapacity` |
| "this qos pipe shares its channel with the one at …, and their capacity, retention, maxEntryBytes and recovery must be written the same [R6]" | `pipe` | Write the same settings on both inputs |
| "subscriber `…` of this channel is already read at … [R6]: give each input its own `subscriber`" | `pipe.subscriber` | Give each input its own `subscriber` |
| "this input sets `…` on its pipe from `…` [R5]; `…` has `admission` and offers only its journal, whose subscribers set only `subscriber` and `start`: remove `…`, or remove `admission` from `…`" | `pipe.…` | Follow the message |
| "kind `…` does not admit writes from outside the graph" | `admission` | Remove `admission` |
| "a source with `admission` has exactly one output port; kind `…` has …" | `admission` | Remove `admission` |
| "the compiled graph is invalid: … does not support required capability …; `defaults.pipeRequirements`, or a port of the connection, requires it" | the input | Choose a pipe that provides it, or relax `defaults.pipeRequirements` |

### Bootstrap

| Message | Location | Fix |
|---|---|---|
| "a source has no inputs: its `bootstrap` is absent or names a provider" | `bootstrap` | Remove it, or name a provider |
| "kind `…` has no bootstrap input port, so it takes no bootstrap provider" | `bootstrap` | Remove it |
| "… requires bootstrap provider `…` [R3]; `…` is declared under `…`, not `bootstrapProviders`: name a declared bootstrap provider, or declare `…` under `bootstrapProviders`" | `bootstrap.provider` | Follow the message |
| "`…` has no single bootstrap output port" | `bootstrap.provider` | The provider's kind cannot serve here |
| "with a bootstrap provider the inputs are not asked for starting state" | `inputs[i].initialState` | Remove `initialState` |
| "`…` requires `startingState` of `…` [M1.d]; `…` gives no starting state on this output: remove `initialState: true`, or read a producer that gives starting state" | `inputs[i].initialState` | Follow the message |
| "`…` requires `startingState` of `…` [M1.d]; `…` relays its input's starting state, but …: remove `initialState: true`, or connect `…` to a producer that gives starting state" | `inputs[i].initialState` | The relay's input reads its own output ("its input `…` reads its own output"), reads nothing ("its input `…` reads nothing"), or reads a producer that gives none ("its input `…` reads `…`, which gives none"); follow the message |

### Stores and providers

| Message | Location | Fix |
|---|---|---|
| "invalid name: …" | the entry | Use a valid name |
| "a store, secret store or identity provider name contains no `/`" | the entry | Rename it |
| "`memory` is reserved: it is the store that always exists" | the entry | Rename the entry; use `memory` without declaring it |
| "`…` is also declared under …; store, secret store and identity provider names are unique across the three sections" | the entry | Rename one |
| "kind `…` is not a registered …" (for example "… is not a registered state store") | `kind` | Register the provider factory with the host (`with_provider_registry`), or fix the kind |
| "kind `…` has several registered versions (…); write `version`" / "kind `…` has no registered version `…`; registered: …" | `kind` / `version` | As for components |
| "an application provider has no factory, so it takes no `version`" / "an application provider takes no `config`; the program builds it" | `version`, `config` | Remove it |
| "the program builds an application store, so DrasiLib cannot give it a temporary location" | `temporary` | Remove it |
| "a memory store has no factory version" / "a memory store has no location, so it takes no `temporary`" | `version`, `temporary` | Remove it |
| "unknown setting; a memory store's one setting is `enableArchive`" / "enableArchive is `true` or `false`" | `config.…` | Fix the setting |
| "kind `…` marks no location setting (x-drasi-location), so its store cannot be temporary" | `temporary` | Remove `temporary` |
| "`…` is the location of a temporary store, which DrasiLib fills from the instance's temporary directory; remove it, or make the store not temporary" | `config.…` | Follow the message |
| A schema violation of the provider's `config`, with its message | `config` | Fix the setting as the provider's schema says |
| The provider kind's own refusal of its `config` (a `ConfigurationRefusal` from its `validate` or its declaration), with its message followed by `[R7]`, and the "with … as resolved now: " prefix when it depends on a reference's current value | `config.<the setting it names>`, or `config` | Fix the setting the provider names. A plugin provider's refusal crosses the plugin interface with the setting it names. A refusal of a setting that holds a secret reference is ignored |
| "… requires store `…` [R3]; this definition declares no store `…` under `stateStores`: declare it there, or name a declared store or `memory`, which always exists" | `stateStore` and other store fields | Follow the message |
| "… requires identity provider `…` [R3]; this definition declares no identity provider `…` under `identityProviders`: declare it there, or name a declared identity provider" | `identity`, `defaults.identity` | Follow the message |

### References and parameters

| Message | Location | Fix |
|---|---|---|
| "a reference inside a longer string is allowed only for a parameter; write `${env:NAME}` or `${secret:NAME}` as the whole value, or `$${` for a literal `${`" | the setting in `config` | Make the reference the whole value |
| "a reference is the whole value here; only a string setting takes a reference inside a longer string" | the setting | Make the reference the whole value |
| "only a parameter reference may be part of a longer string; write `…` as the whole value" | the string setting | Make the reference the whole value |
| "references are allowed only inside a `config` block and in settings; this field is structural" | the field | Write a literal |
| "`${…}` is allowed only inside a `config` block" | the setting | A `${secret:…}`, `${secret-json:…}` or `${env-json:…}` reference outside `config`: move it into a `config` block, or use `${env:…}` or `${param:…}` |
| "`${env:…}` names no environment variable" / "`${secret:…}` names no secret" | the setting | Write the name |
| "only `${env:NAME:-default}` takes a default" | the setting | Remove the default |
| "a secret setting cannot take a reference with a default; write `${env:NAME}` or `${secret:NAME}`" | the setting | Remove the default |
| "this setting is secret: write `${secret:NAME}` or `${env:NAME}`; a literal or a parameter is refused" | the setting | Use a secret or environment reference |
| "a parameter cannot fill a secret setting; write `${secret:NAME}` or `${env:NAME}`" | the setting | As above |
| "`${secret:…}` requires `secrets` [M1.k]; the definition declares no secret store: declare one under `secretStores`" | the setting | Declare a secret store |
| "`${secret:…}` is ambiguous: the definition declares several secret stores (…); write `${secret:<store>/…}`" | the setting | Name the store |
| "this reference requires secret store `…` [R3]; this definition declares no secret store `…` under `secretStores`: declare it there, or name a declared secret store" | the setting | Follow the message |
| "secret store `…` may reference only the environment in its own settings (`${env:NAME}` or `${env-json:NAME}`), not a secret" | the setting in the secret store's `config` | Read the value from the environment (`${env:NAME}` or `${env-json:NAME}`): a secret store's configuration reads no secret store |
| "secret-store configuration field … may reference only the environment (env:NAME or env-json:NAME)" (the Host's check of the change) | the secret store's `config` | As above |
| "`${definition:…}` is filled only when a definition is read from a file" / "${definition:dir} needs a definition read from a file" | the setting | Load the definition from a file, or write the path |
| "unknown placeholder ${definition:…}" / "unterminated placeholder in "…"" | the setting | Use `${definition:dir}` |
| "unterminated reference in "…"" | the setting | Close the reference with `}` |
| "`…`: the environment variable … is unset" | the setting | Set the variable, or add `:-default` |
| "`…`: the environment variable … does not hold JSON" | the setting | Fix the variable's value |
| "`…`: resolves to …, which the setting does not take: …" | the setting | Give a value of the setting's type |
| "`…`: resolves to …, which is not text" | the string setting | Give a text value |
| "`…`: resolves to …; it is at least 1" | the setting | Give a positive value |
| "`…`: resolves to …, and `…` (`…`) to …; they fill one setting, so they must be equal" | the setting | Give the two references one value |
| "a parameter name is not empty and has no whitespace, control characters, `$`, `{` or `}`" | `parameters.…` | Rename the parameter |
| "env names an environment variable: not empty, without `=`, whitespace or control characters" | `parameters.….env` | Fix the variable name |
| "parameter … is not declared under parameters" | the reference | Declare it |
| "parameter … has no value: none is given for this run, the environment variable … is unset and it has no default" / "parameter … has no value: none is given for this run and it has no default" | the reference | Give a value (`with_parameters`), set the variable, or add `default` |
| "a value was given for a parameter the configuration does not declare" | `parameters.…` | Remove the value, or declare the parameter |
| "parameter … is a map or list and cannot be part of a longer string" | the setting | Use the parameter as the whole value |

### Plugin settings

| Message | Location | Fix |
|---|---|---|
| A schema violation, with the plugin's message, such as "unknown configuration field …", "missing configuration field …", "configuration field … is not one of its supported values", "configuration field … is below its minimum" or "configuration field … exceeds its maximum" | `config.<the setting it names>` (a nested setting by its dotted path, a list item as `[i]`) | Fix the setting as the plugin's schema says. A setting the kind does not take is refused at its key: the MySQL and SQL Server snapshot providers take only their snapshot settings, so a source-only setting such as `startFrom` or `barrierTable` is refused there (their own check says "… is not a setting of a standalone MySQL snapshot" or "… is not a setting of a read-only SQL Server snapshot") |
| The plugin's own refusal from `declare` (a `ConfigurationRefusal`), with its message followed by `[R7]` | `config.<the setting it names>`, or `config` | Fix the setting the plugin names. DrasiLib asks only for a component the change adds or updates, and ignores a refusal of a setting that holds a secret reference, which the plugin sees as written |
| "with … as resolved now: …" (a prefix) | the setting | The refusal depends on an environment reference's current value: change the value or the setting |
| "`…` is a derived setting (`…`): DrasiLib fills it in from the graph, and an author never writes it" | `config.…` | Remove it |
| "`…` declares no record namespace: it has no factory to declare one" / "kind `…` declares no record namespace for its port `…`, so `…` cannot be named here" / "`…` passes on the namespace each record arrives with, so the namespace of its records cannot be named" | `config.…` | Name a producer whose records carry a namespace it declares |
| "the component's ports changed when DrasiLib added its derived settings; a plugin's ports cannot depend on a derived setting" | `config` | A defect of the plugin |
| "an application component has one input port, so its inputs must carry one record schema" | `inputs` | Read producers of one record schema |
| "the kind's declaration is defective: …" | `kind` | A defect of the plugin |

### Isolation

| Message | Location | Fix |
|---|---|---|
| "an isolation group's name is 1 to 64 ASCII letters, digits, `-` or `_`" | `isolation` | Rename the group |
| "`…` requires this process [R3]; it is an application component, an object of this program, and `isolation` runs it in another process: remove `isolation`, or give `…` a plugin kind" | `isolation` | Follow the message |
| "a host's own component runs in the instance itself, never in an isolation group" | `isolation` | Remove it |
| "an isolated component connects through bridges, and kind `…` is not registered" | `isolation` | Register DrasiLib's built-in bridge (`drasi_bridge::built_in()`, the `drasi.source/bridge` and `drasi.reaction/bridge` kinds) with the host's plugin registry |
| "`…` runs in another instance, and a control input does not cross an isolation boundary" | `controlInputs[i]` | Put both in one instance |
| "bootstrap provider `…` runs in another instance; a source and its provider run in one instance" | `bootstrap` | Put both in one instance |
| "`…` runs in another instance, and current output is not read across an isolation boundary" | `snapshots.outputs[i]` | Put both in one instance |
| "`…` runs in … and `…` in …, so this input reads through a volatile bridge; a durable `qos` or `retained` pipe across an isolation boundary is not available" | `inputs[i].pipe.kind` | Use a volatile pipe, or put both in one instance |
| "`…` runs in … and `…` in …; `…` keeps what it accepts in its admission journal, which its subscribers read in its own instance" | `inputs[i]` | Put the subscriber in the source's instance |
| "`…` passes on the namespaces of its inputs and has none, so the bridge of this input has no namespace to carry" | `inputs[i]` | Read a producer that declares a record namespace |
| "the bridge of this input declares the namespaces it carries: …" / "the `…` bridge of this input is refused: …" | `inputs[i]` | Follow the bridge's message |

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
| "step `…`: …" | the step's `config` | The step's kind refused its settings; follow its message |

### Recovery

`…` after a component's name stands for " that survives `processRestart`",
which a refusal adds when `recovery.failureScope` is written.

| Message | Location | Fix |
|---|---|---|
| "`…` has no data input, so only `acceptance` applies to it" | `recovery` | Ask only for `acceptance` |
| "`committedProcessing` requires `atomicCommit` of the component itself [M1.e]; with `publication: nonAtomic` it publishes its output outside the commit of its state" | `recovery.guarantees[i]` | Remove `publication: nonAtomic` |
| "`committedProcessing` that survives `processRestart` requires `persistence` of the store of `…` [M1.h]; store `…` provides none" | `recovery` | Put the component on a durable store |
| "the `recovery` of `…`… requires `persistence` and `replay` of this connection [M1.f]; …" | `inputs[i]` on the path | The reason is "a `broadcast` pipe drops entries when it is full", "its pipe drops the oldest entries (`retention: pruneOldest`)", "its pipe skips entries it no longer has (`gapPolicy: skipWithNotification`)" or "its pipe is kept in a volatile store, which does not survive `processRestart`": use a `qos` or `retained` pipe on a durable store with `retention: backpressure` and `gapPolicy: strict` |
| "`publication` of `…`… requires `persistence` and `replay` of each reader's connection [M1.f]: a `qos` or `retained` pipe that keeps it; …" | the reader's input | As above; "its pipe keeps nothing a restart can publish again" for any other pipe |
| "`externalEffects` requires `exactlyOnceDelivery` of the component's destination [M1.g]; no component on this path declares it" | `recovery.guarantees[i]` | Remove the guarantee |

## Compatibility refusals

The configuration check matches the whole proposed state, in three
dimensions; see [When checks run](capabilities.md#when-checks-run). Each
refusal is at the field that asks.

| Message | Location | Fix |
|---|---|---|
| "`…` requires `…` of `…` […]; `…` provides …" with a remedy: "give `…` `admission` or a persistent output, read it through a persistent lossless `qos` pipe, or keep `…` on a volatile store" (restartable output, M1.a); "put `…` on a persistent store, or set `deliveryGuarantee: atLeastOnce`" (exactly-once delivery); "read a producer whose output carries an identity" (output identity); "remove `initialState: true`, or read a producer that gives starting state" (M1.d); "remove `publication: nonAtomic` from `…`, or ask for a weaker guarantee" (M1.e) | `inputs[i].from`; `inputs[i].initialState` for M1.d, `inputs[i].pipe` for R4 | Follow the remedy |
| "`…` cannot read `…` […]: …" | `inputs[i].from`, or `inputs[i].pipe` for R4 | Follow the reason |
| "`…` requires `…` of its connection to `…` [R4]; the connection's pipe does not provide it: choose a pipe that provides `…`" | `inputs[i].pipe` | Choose such a pipe |
| "`…` requires `exactlyOnceDelivery` of its connection to `…` [M1.c]; the connection's pipe can drop entries it accepted, which no replay restores: read `…` through a lossless pipe (`bounded`, or `qos` with `retention: backpressure`)" | `inputs[i].pipe` | The producer replays its output, but a pipe without backpressure (`broadcast`, or `qos` with `retention: pruneOldest`) can drop an entry the producer has already confirmed. Use a lossless pipe |
| "`…` requires `atomicCommit` along its recovery path [M1.e]; `…`, which it reads through this input, publishes outside its commit: remove `publication: nonAtomic`, or ask for a weaker guarantee" | `inputs[i].from` | Follow the message |
| "`…` keeps its output in persistent state until each subscriber acknowledges it, and requires `persistence` of this connection [R4]; the connection provides none: read it through a `qos` pipe on a store that provides `persistence`, with `retention: backpressure`" | `inputs[i].pipe` | Follow the message |
| "`recovery` keeps the channel's replay receipts and requires `persistence` of its store [M1.h]; the store provides none: name a store that provides `persistence`" | `inputs[i].pipe.stateStore` | Follow the message |
| "`recovery` receives `…`'s outputs again after a restart by their identity and requires `outputIdentity(durable)` of `…` [M1.o]; `…` provides …: remove `recovery`, or read a producer whose output identity is durable" | `inputs[i].pipe.recovery` | Follow the message |
| "`…` requires `…` of its delivery tracking [M1.h]; store `…` provides none: name a store that provides `…`" (also "of its admission journal", and "of its `…`" for another slot) | `delivery`, `admission.stateStore`, `stateStore` | Supply the missing capability: `persistence`, `indexedState` or `keyValueState`. Each slot requirement is checked separately; see the [slot mapping](capabilities.md#state-store-services-and-slot-requirements) |
| "a durable journal is kept in its store's indexes and requires `indexedState` of its store [M1.h]; the store provides none: name a store that provides `indexedState`" | `inputs[i].pipe.stateStore`, or `admission.stateStore` | Name a store that provides `indexedState` |
| "shared storage requires `indexedState` of its store [M1.h]; name a store that provides `indexedState`" | `resources.…` | A shared-storage resource written through the low-level API: give it a store that provides `indexedState` |
| "`…` requires its starting state of `…` [R2]; `…` does not match it: …: name a bootstrap provider that pairs with `…`, or remove its `bootstrap`" | `bootstrap.provider` | Follow the message |
| "`…` keeps data in `…`, which provides `persistence`, and requires `stableComponentIds` [M1.i]; the configuration store is in memory and predictable component IDs are off: configure a persistent configuration store, turn on predictable component IDs, give `…` an `id`, or keep `…` on a store without persistence" (also "keeps external state keyed by its ID and", and in an isolation group "the configuration store is in memory") | `stateStore`, `admission.stateStore`, the store's default, or the component | Follow the message |
| "persistent configuration requires reconstructible components [M1.j]; `…` is an object the program built, which the configuration cannot build again" | the component | Use a plugin kind or a `kind: drasi.<role>/application` component, or a memory configuration store |
| "`…` requires `secrets` [M1.k]; this definition declares no secret store: declare one under `secretStores`" (in an isolation group: "isolation group `…` sees no secret store: declare one in the definition") | the setting | Declare a secret store |
| "`…` requires `identity` [M1.l]; this definition declares no identity provider: declare one under `identityProviders`" | `identity` | Declare one |
| "a temporary store requires `temporaryStorage` of the instance [M1.m]; the program gave no temporary directory: give one (`DrasiLibBuilder::with_temporary_directory`), or name a store that is not temporary" | `temporary` | Follow the message |
| "`…` runs in a child instance and requires `childInstanceIsolation` [M1.n]; this host does not run child instances", or "… requires `temporaryStorage` [M1.m]; the program gave no temporary directory (`DrasiLibBuilder::with_temporary_directory`)" | `isolation` | Give the builder an isolation host (`with_isolation_host`) and a temporary directory |
| "kind `…` always requires `…` of its scope […]; …" | `kind` | Provide the capability, as the reason says |
| "`…` requires `…` […]; …", such as "`…` requires `configurationPersistence` [M1.i]; the configuration store is in memory: configure a persistent configuration store", or "no provider in scope provides `…`" for another capability | the component | Provide the capability |
| "`…` requires the secret store this reference names [R3]; this definition declares no such store: declare it under `secretStores`, or remove the reference" | the setting | Follow the message |
| "the activation wait graph has a cycle [R1]: …; none of them would start: remove the explicit `activation: requiresRunning`, or `waitForSubscribers`" | the `activation` that closes it, else `waitForSubscribers` | Follow the message |
| "with … as resolved now: …" (a prefix) | as for the message | The refusal depends on a reference's current value: change the value or the configuration |

At binding the same mismatches are reported on the subscriber as
`GraphError::Incompatible` ("component … is incompatible: …: …"), with an
`Incompatibility` cause such as "the input requires `…` of the producer's
output, which provides … […]", "the input requires `exactlyOnceDelivery` of
the connection, but its pipe can drop entries, or neither the producer's
output nor the pipe provides `replay` [M1.c]", "the connected output cannot
supply the requested initial state [M1.d]", "slot '…' requires `…` of its
bound resource, which does not provide it [M1.h]", a bootstrap pairing
mismatch ([R2]), or "the subscriber keeps its progress, but its producer can
neither re-read its live stream nor catch it up from history through this
subscriber's bootstrap edge". The edge stays unbound and the rest of the graph
runs; the failure clears once either side changes.

## Query refusals

The query plugin (`drasi.continuous-model/query`) parses `config.query` when
it declares a component, so a definition whose query does not parse is
refused at `continuousModels.<name>.config.query` with "the query does not
parse: parser error: … [R7]". The query-form API (`QueryConfig`) reports the
same failure inside `GraphError::Validation` ("component … validation
failed: …"). A continuous query only reads the graph and emits changes to
its result:

| Query | Message | Fix |
|---|---|---|
| Cypher `SET` | "the query does not parse: parser error: error at …: expected no SET clause: a continuous query is read-only [R7]" | Remove the clause |
| Cypher `DELETE` | "the query does not parse: parser error: error at …: expected no DELETE clause: a continuous query is read-only [R7]" | Remove the clause |
| A GQL statement that changes data | a parse error: "the query does not parse: parser error: error at …: expected … [R7]" | Remove the statement; the GQL grammar has none |
| `ORDER BY`, `LIMIT` or `SKIP` | a parse error, as above | Remove it: a continuous query emits result changes, not ordered snapshots |
| A variable-length relationship pattern, such as `-[:LINK*1..3]->` | "Unsupported query feature: variable-length relationship patterns" | Use fixed-length patterns |
| Cypher: a `MATCH` in a query part after a `WITH` | "Unsupported query feature: MATCH after WITH" | Put every `MATCH` before the first `WITH`; only the first part's `MATCH` is solved |

The last two queries parse, so the definition is accepted; the component
fails when it starts and builds its query, with the message as its error
(`QueryBuilderError::UnsupportedFeature`).

## Apply refusals

`apply_definition`, `preview_definition`, `apply_host_change` and
`make_values_permanent` return `DrasiError::InvalidConfig` ("the request is
refused") carrying the `DefinitionError`; an error carrying a
`ManagementError` (see [Configuration store failures](#configuration-store-failures));
or the recovery transition's error when a recovery domain cannot change.

| Message | Location | Fix |
|---|---|---|
| "the definition is for instance `…`, and this instance is `…`" | `instance.id` | Apply it to its instance, or fix `instance.id` |
| "allowExternalComponentIds cannot change after the instance is seeded; it is …" | `instance.allowExternalComponentIds` | Write the stored value |
| "`instance` describes the whole instance: a merge may write it only as the instance has it; apply the whole definition to change it" (also `defaults`) | `instance`, `defaults` | Apply with `ApplyMode::Replace` |
| "component … is kind `…`; a component's kind cannot change in place, so remove `id` to replace it" | `kind` | Remove `id` to replace the component |
| "component … runs …; moving a component to another instance deletes it and creates a new one, so remove `id` to move it" | `isolation` | Remove `id` |
| "`…` is the name of component …, which the merge keeps; a name belongs to one component" | the component | Rename one |
| "component `…` is version … of kind `…`; a component's version cannot change in place (CW-95)" | `version` | Remove the component and add it again |
| "application component `…` cannot change in place, only be renamed; the `replace` directive builds it again" | the component | Rename only, or use the `replace` directive |
| "component `…` has an incomplete accepted update (operation …); it can be updated again once that update completes" | the component | Wait for the update to complete |
| "component `…` binds its own inputs, which cannot change while it is built (CW-94); the `replace` directive recreates it with its new inputs" | `inputs` | Add the `replace` directive |
| "`replace` names `…`, which is not a component of the configuration the request produces" (also `restart`) | `directives[i].replace[j]`, `directives[i].restart[j]` | Name a component the request keeps |
| "`retire`: the request retires no recovery domain; retiring one needs a stopped instance and a request that removes the whole domain" | the request | Stop the instance and remove the whole domain |
| "making values permanent removes parameter declarations nothing uses any more, which a merge never does; use ApplyMode::Replace" | the request | Use `ApplyMode::Replace` |
| "parameter `…` is not declared" / "no environment reference to `…` outside a secret setting is stored; a secret is never made permanent" | the selection | Select a stored reference |
| "the instance already has a component named `…`; an addition is a new component" / "the request adds two components named `…`" | the added entry, in a request that adds components (`create_component`, `create_managed_component`, or `apply_configuration` with `additions`) | Rename, or edit the existing component |

A host's change (`apply_host_change`) also refuses: "`…` is not a host of
this instance; the program declares its hosts with `with_host_owner`",
"`…` describes the author's instance; a host's change cannot write it",
"`…` is not a component, store or provider of host `…`", "`…` belongs to
…", "the request both puts and removes `…`", "component `…` reads a
component the request removes; remove it or put it without that input" and
"component `…` uses `…`, which the request removes; remove it or put it
without that".

A changed store, secret store or identity provider entry that running
components use is planned from the change of its fingerprints (see
[Managed configuration](managed-configuration.md#resource-dependencies)). The
request is refused when the plan would discard their data ("a state change
of resource … discards the data its users keep in it, which changes their
recovery domain; only the `retire` directive allows that"), when one of them
has an incomplete accepted update ("component … already has an incomplete
accepted update"), when one is not built by a factory ("external resource
users require explicit removal and addition"), when its factory refuses to be
recreated with its state kept, and for a resource the graph borrows ("live
recipe updates cannot take authority over borrowed resource …").

A change of a recovery domain that no component update plans is refused with
the transition's error, and the refusal names the condition that blocked it:
"the instance is running; a verified drain needs it stopped" or "the graph
does not yet run the accepted configuration", followed by why the components'
update plans did not cover the change, when they did not.

## Start refusals

`DrasiLibBuilder::build` and `DrasiLib::start` match the stored configuration
again with this run's values and this process's facts. `build` returns the
refusal as `DrasiError::InvalidConfig`.

| Message | Where | Fix |
|---|---|---|
| "the configuration's references do not resolve for this start", with the `DefinitionError` | the start | Set the variables and parameters it names |
| "this start resolves new values for … (`…`), and the change they make is refused" | the start | Restore the earlier values, or apply the change explicitly (with `retire` when it changes a recovery domain) |
| "`…` requires an application component of the program [R3]; the program supplies no constructor for `…`: supply one (`DrasiLibBuilder::with_application_component`), or remove `…`" | `<section>.<name>.kind` | Supply the constructor |
| "the program supplies a constructor for application component `…` [R3]; the configuration declares no application component `…`: declare it, or remove the constructor" | the start | Follow the message |
| "store `…` requires a store of the program [R3]; the program supplies no store `…`: supply one (`DrasiLibBuilder::with_state_store`, or the host's resolver), or remove `…`" | `stateStores.<name>.kind` | Supply the store |
| A [compatibility refusal](#compatibility-refusals) of no component in particular, such as a temporary store without a temporary directory [M1.m] | the start | Follow the message |
| "store … is temporary and needs the instance's temporary directory, which the program did not give (`with_temporary_directory`)" | the start | Give a temporary directory |
| "the configuration runs components in isolation groups (…), and this host cannot run child instances" | the start | Give an isolation host |
| "isolated components need the instance's temporary directory" / "bridges between isolated components need the instance's temporary directory" | the start | Give a temporary directory |
| "bridge socket path … is longer than … bytes; give the instance a shorter temporary directory" | the start | Use a shorter temporary directory |
| "component … will not be created: …" | a warning in the log | The component's configuration fails a check with this run's values: it is not created, and the rest of the instance starts. Fix the value it names |
| "persistent instances restore authoritative definitions; add reconstructible components through apply_desired_state instead of preconstructed builder objects" | `build` | Remove `with_components` and `with_component_batch_factory`, or use a memory configuration store |

## Export refusals

`DrasiLib::export_definition` and `drasi_lib::definition::export` return
`ExportRefused`, listing each item a definition cannot say;
`export_definition` returns it as `DrasiError::InvalidConfig` carrying it.
When the committed configuration cannot be confirmed, `export_definition`
returns `DrasiError::InvalidState` ("the configuration cannot be confirmed")
instead, carrying the `ManagementError::ConfigurationUnconfirmed` cause.

| Item | Cause |
|---|---|
| "resource `…` is a custom `…` entry, which no definition can produce" | The configuration was written through the low-level API |
| "resource `…` has no recorded origin, so no definition says what generates it" | As above |
| "the connection … uses an external pipe, an object the program supplied" | As above |
| "the connection … waits for an endpoint the configuration does not declare" | As above |
| "the retained pipe of the connection … keeps no record of its store" | As above |
| "component `…` is an object the program supplied, which has no kind" | A preconstructed component |
| "component `…`: kind `…` version `…` is not registered, so its settings cannot be read" | Register the kind with this host |
| "… at `…` holds a literal in a secret setting, which a definition never writes" | A secret stored as a literal through the low-level API |
| "… at `…` names component …, which the configuration does not have" | An ID that names no component |
| "… at `…` refers to resource `…`, which is not a declared secret store" / "…, which resolves no environment variable" | A reference to a resource the definition cannot name |
| "… at `…` holds the namespace `…`, which no component's records carry" | A namespace that names no output |
| "… at `…/…` holds a step without a name and kind" / "… at `…/…`: step `…` is kind `…` version `…`, which is not registered" | A transaction step the definition cannot write |

`DrasiLib::current_config` writes each continuous model that is not a
query-form Continuous Query as its definition entry. A model a definition has
no entry for (an object the program supplied, or a component of a host) is
left out; one whose entry cannot be written makes `current_config` fail with
`DrasiError::InvalidConfig` carrying the `ExportRefused`.
`get_continuous_model_config_by_id` and `get_continuous_model_config_by_name`
refuse a model with no entry with `DrasiError::InvalidConfig`: "component `…`
is an object the program supplied, which has no kind" or "component `…` is
not part of the author's configuration".

## Configuration store failures

**`ManagementError`** (`drasi_lib::management`), carried by the errors of
the configuration APIs:

| Variant | Message | Fix |
|---|---|---|
| `RevisionConflict` | "configuration revision conflict: expected …, current …" | Read the current revision and apply again |
| `RequestConflict` | "request ID was already used for a different desired configuration" | Use a new request ID |
| `RequestExpired` | "configuration request has expired; inspect current configuration before creating a new request" | Inspect, then send a new request |
| `GeneratedRequestIdRequired` | "this store requires an ID from new_configuration_request_id or ConfigurationSession::new_request_id" | Generate the request ID with `new_configuration_request_id` |
| `RequestBatchFull` | "configuration request batch is full; obtain a new request ID before submitting new work" | Generate a new request ID |
| `ChangesNotRetained` | "configuration changes after revision … are no longer retained; the journal holds every change after revision …" | Read the changes from a retained revision, or the current configuration |
| `ConfigurationUnconfirmed` | "configuration state could not be confirmed; reconcile before reading authoritative desired state" | Retry after the instance reconciles, with the same request ID; a new ID cannot resolve an uncertain outcome |
| `UnsupportedOperation` | "configuration store does not support …" | The store does not implement the optional operation (snapshot listing or deletion, keeping the journal's incarnation) |
| `AlreadyOwned` | "instance … already has a configuration owner" | Another instance holds this instance's configuration; shut it down |
| `Closed` | "configuration store session is closed" | Build a new instance |
| `SnapshotExists` | "configuration snapshot … already exists" | Choose another snapshot name |

A configuration request is also refused:

| Message | Fix |
|---|---|
| "the instance is not initialized; its configuration cannot be managed yet" (`DrasiError::InvalidState`) | Initialize the instance first |
| "request ID must contain 1..=1024 bytes" | Use a request ID of 1 to 1024 bytes |
| "instance is shut down" | Build a new instance |
| "management operation interrupted; resolve request ID before retrying" | The request may have been accepted: retry it with the same request ID |
| "configuration snapshot does not exist" | Restore a snapshot that exists |

A stored desired configuration of another format is refused, not migrated:
"unsupported desired instance version …; this release reads version 3.
Configuration written by earlier releases, including their source and
reaction records, is not migrated: use fresh configuration and state without
deleting the old data" (`UnsupportedDesiredInstanceVersion`).

`RedbConfigurationStore` refuses at open a database of another format
("unsupported configuration database format …; this release reads formats 9
and 10. Databases written by earlier releases, including their source and
reaction records, are not migrated: use a fresh database"), a key that does
not open the database ("configuration authentication failed: wrong key or
damaged record"), and a receipt-expiry policy that differs from the one the
database keeps ("persisted receipt expiry cannot be disabled or silently
reconfigured"). It refuses a configuration session while a key rotation runs
("configuration encryption key rotation is in progress") or after an
uncertain one ("configuration encryption key is unconfirmed; reopen the
database"), and a second session for one instance (`AlreadyOwned`).
`rotate_key` refuses while a session is open ("close every configuration
session before rotating its database key"), while another rotation runs
("configuration key rotation is already in progress") and after an uncertain
rotation ("configuration encryption key is unconfirmed; reopen the
database"); a rotation whose commit is uncertain fails with "key rotation
outcome is unconfirmed; reopen with the original or replacement key". See
[Managed configuration](managed-configuration.md#encryption-key-rotation).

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

`load_plugin_from_path` and `PluginLibrary::from_definition` return a
`HostError` whose `kind()` is `Load`. `PluginLoader::load_all` reports each
plugin file that does not load in `PluginLoadBatch::failures`, with its
message ("Plugin … has ambiguous shared-library candidates: …" for a plugin
with several shared libraries), and returns a `HostError` only when it
cannot read the directory.

| Message | Fix |
|---|---|
| "unsupported plugin ABI: … does not export the Drasi plugin ABI …" | Build the plugin against this host's plugin ABI. Before 1.0 a host accepts only its own major and minor ABI version |
| "unsupported plugin ABI version: host=…, plugin=… (requires the same major and minor before 1.0, then the same major and an older or equal minor)" / "unsupported plugin ABI version: host=…, binary=…" | As above (registry resolution and download) |
| "Failed to load …" | The operating system cannot load the file |
| "plugin target mismatch: expected …, got …" | Build the plugin for this platform |
| "plugin metadata symbol is missing" / "plugin entry symbol is missing" / "library does not export the … table" / "incomplete plugin table" | The library was not built with `export_plugin!` and its `dynamic-plugin` feature |
| "plugin has no component, bootstrap or provider factories" | The plugin registers nothing |
| "duplicate bootstrap factory" / "duplicate provider factory …" | The plugin registers a kind twice |
| "factory … does not describe configuration field …" / "provider factory … does not describe configuration field …" / "bootstrap factory … does not describe configuration field …" | Every configuration field needs a description |
| "configuration key `…` is not lowerCamelCase" (for a component factory: "factory … publishes an invalid configuration", with that cause) | Write every configuration key, at every nesting level, in lowerCamelCase (`intervalMs`, `host`); a component, bootstrap or provider factory with another key is refused |
| "factory … declares an invalid configuration" / "factory … publishes a configuration in its metadata that differs from its declared configuration" / "factory … is inconsistent with its declaration" | A defect of the plugin's metadata |
| "… is … but its implementation is …" (activation credentials, bootstrap coordination, owned-state inventory) | A declared capability needs its implementation |
| "an owned-state inventory requires erases_owned_state: pruning erases what deletion erases" | Declare `erases_owned_state` |
| "provider factory … declares the role … but implements …" | A defect of the provider plugin |
| "provider factory … must provide exactly … as a … kind" | A provider kind's `provides` list is exactly its role's: `secrets` for a secret store, `identity` for an identity provider, `indexedState` and `keyValueState` for a state store. `ProviderFactoryMetadata::new` declares it; `KindCapabilities::secret_store()`, `identity_provider()` and `state_store()` give it |
| "state store factory … declares a request concurrency; state stores have none" / "provider concurrency must be 1..=…" | Leave a state store's concurrency unset; give a secret store or identity provider a concurrency of 1 to 64 (`with_max_concurrency`) |
| "bootstrap factory … declares a pairing only a PairedBootstrapFactory serves" | Serve a paired bootstrap provider through `PairedBootstrapFactory`, and declare a pairing only there |
| "source progress requires a source" / "source admission requires a single-output source" / "output snapshot reads require a reaction or continuous model" / "host-owned batching requires a reaction" / "component state requires a source or reaction" | The factory declares a Host service its role cannot use; declare it only on that role |
| "source admission owns the source's replay; it cannot also declare a progress owner" / "a delivery reaction's deliveries are Host-owned; it cannot also declare Host-owned batching" / "bootstrap coordination requires a source declaring source progress" / "bootstrap coordination cannot also declare component state" | The factory declares Host services that contradict each other: declare only one of the two. Bootstrap coordination needs `source_progress` and does not take `component_state` |
| "plugin requests … I/O workers; at most … are supported" | Request fewer I/O workers |
| "query instrumentation requires a continuous model" | Opt into query instrumentation (`supports_query_instrumentation`) only for a continuous model factory |

Other defects of a plugin show only when a component or provider of it is
declared, built or called. When DrasiLib finds a declaration defective while
checking a definition, it reports it at `kind` as "the kind's declaration is
defective: …".

| Message | Fix |
|---|---|
| "kind … declares a claim outside its lists" / "kind … declares a relay it does not project" / "kind … declares fingerprints of version … but its fingerprint version is …" / "kind … declares an inconsistent instance" | A defect of the plugin's capability declarations; see [Capabilities](capabilities.md#a-kinds-four-lists) |
| "factory does not declare source progress" (also source admission, output snapshot reads, on-demand credentials, component state, activation credentials, bootstrap coordination, source/bootstrap coordination) | The plugin's component uses a host service its factory does not declare |
| "continuation handler does not match its declared capability" / "wakeup handler does not match its declared capability" / "reaction batch handler does not match its declared capability" / "management capability mismatch" (a continuous model's updates handler) | Refused when the component is built: the component returns a handler (`continuations()`, `wakeups()`, `batching()`, `ContinuousModelLogic::updates()`) its factory does not declare, or declares one it does not return. Return a handler exactly when the factory's capabilities declare it |
| "provider requests are refused until OPEN succeeds" / "provider OPEN runs once, before requests" (status `PROTOCOL`) | A provider plugin refuses a request that arrives before its OPEN succeeds, and a second OPEN. Open the provider once, before its first request |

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
| `drasi.source/http` | HTTP 429 with `Retry-After` (a full journal or busy source); 503 with `Retry-After` when the source is closed or its acceptance is unknown |
| `drasi.source/grpc` | error kind `CapacityExhausted` |
| network admission, any transport | "the journal had no capacity before the request deadline; retry the same session, sequence and event later" |
| `SourceAdmission::admit` | an error once the caller's deadline passes |

Retry the same session, sequence and event; the journal keeps receipts so a
retried write is not added twice.

A source with `admission` that no component reads yet refuses every write
("admission requires at least one active subscriber obligation"); it accepts
writes once a component reads it.

### Other graph errors

`GraphError` is returned by graph and component-handle operations. The ones a
user commonly sees:

| Variant | Message |
|---|---|
| `Incompatible` | "component … is incompatible: …: …" (see [Compatibility refusals](#compatibility-refusals)) |
| `Validation` | "component … validation failed: …": a check of the component's addition, update or stop failed, such as its factory's refusal of its configuration |
| `Creation` | "component … construction failed: …"; a creation check that cannot be read gives the cause "creation check lock is poisoned: a thread panicked while holding it", and the build fails terminally |
| `ResourceCreation` | "resource … construction failed: …"; without a resource resolver (`with_management_resources`) the cause is "no resolver supplied for resource …" |
| `Topology` | "invalid graph topology: …", such as "invalid graph topology: input merge names an undeclared component `…`", "invalid graph topology: require_downstream_ready names an undeclared component `…`" or "invalid graph topology: lifecycle policy names an undeclared component or relationship" |
| `ExternalComponentId` | "externally assigned component UUID … is not permitted; create the component through DrasiLib or enable allowExternalComponentIds when constructing the instance" |
| `DuplicateComponentId`, `DuplicateComponentName` | "component UUID already belongs to …", "component name already belongs to …" |
| `OperationInProgress` | "a conflicting component lifecycle operation is still in progress" |
| `ReconciliationTimeout` | "reconciliation did not reach its processing or cleanup boundary before the deadline" |
| `CreationStopped` | "component … was stopped before its construction completed; start it to retry construction" |
| `StaleRevision`, `StalePreview` | "graph revision changed: expected …, actual …", "reconciliation impact changed at revision …; obtain a new preview" |
| `ControllerClosed` | "the graph controller is closed" |

A batch of components, given to the builder (`with_components`,
`with_component_batch_factory`) or added later (`add_components`,
`create_components`), is merged into the graph's topology. A component whose
UUID or name the topology already has is refused (`DuplicateComponentId`,
`DuplicateComponentName`), and a resource the batch declares again must have
the same declaration, configuration, dependencies and handle: "resource …
already exists with a different declaration or binding".
