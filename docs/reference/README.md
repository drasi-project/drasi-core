# Technical reference

The technical reference is for looking things up: formats, settings, names,
defaults and refusals, in tables with short examples. The
[developer guide](../../lib/docs/developer-guide/README.md) teaches drasi-lib
in order and links here for the detail; the
[maintainers guide](../../lib/docs/computation-graph-maintainers-guide.md)
explains the internals.

## Configuration

| Page | Contents |
|---|---|
| [Graph definition format](graph-definition.md) | The graph definition document, field by field: components, inputs, pipes, state stores, secret stores, identity providers, parameters and references, with defaults and refusals |
| [Settings](settings.md) | Builder, instance and query settings, lifecycle deadlines, the configuration store and Host SDK settings, with their defaults |
| [Managed configuration](managed-configuration.md) | Desired configuration, reconciliation and the optional persistent configuration store |
| [Capabilities and compatibility](capabilities.md) | The capability set, the four lists each kind publishes, what `declare` returns, and when compatibility is checked |
| [Errors and refusals](errors.md) | `DrasiError` and its typed causes, and every refusal and runtime failure by area, with its meaning and fix |

## Runtime model

| Page | Contents |
|---|---|
| [Schemas, ports and pipes](schemas-ports-pipes.md) | Data contracts, ports, connections and the pipe families, with their ordering, acknowledgement and recovery guarantees |
| [Pipe QoS and durable handoffs](pipe-qos.md) | `qos` pipes: shared and lossy multicast, durable journals with per-subscriber progress, delivery completion (`DeliveryRunner`), replay and admission receipts |
| [Transaction model](transaction-model.md) | `TransactionModel` (`drasi.continuous-model/transaction`): a linear sequence of continuous model steps with one commit, built in code or from a graph definition |
| [Middleware model](middleware-model.md) | `MiddlewareModel` (`drasi.continuous-model/transactional-middleware`): query middleware on graph changes without a query |
| [Source-time merging](time-merge.md) | `SourceTimeMergeModel` (`drasi.continuous-model/source-time-merge`): merging source streams by source-change time |
| [Application components](application-components.md) | The built-in application source, reaction and bootstrap provider in `drasi_lib::application` |
| [In-process component contract](component-contract.md) | The traits an in-process component implements (`Component` and its role traits), `ComponentFactory`, and the specification and contexts a factory gets, with their required and optional methods |

## Plugins

| Page | Contents |
|---|---|
| [Plugin catalogue](plugins.md) | Every plugin and kind in this repository, with its role, inputs and outputs, and links to its configuration and standard |
| [Plugin interface](plugin-interface.md) | The plugin ABI and payload format, exported symbols, Host services, the SDK traits by role, loading, and the conformance kits that test a plugin |

## Operation and API

| Page | Contents |
|---|---|
| [Telemetry](telemetry.md) | Every span, metric and log target, with its labels and meaning; telemetry settings and the logging API |
| [API entry points](api.md) | Where to start in each crate's rustdoc, the crate features, the `DrasiLib` methods by family and the query result types |
| [Test controls](test-controls.md) | The `test-support` feature: per-continuous-model clocks and output frontiers for deterministic tests, and its other test helpers |

The words used throughout are defined in the [glossary](../glossary.md), and
the forms of factory kinds and other identifiers in
[identifiers](../identifiers.md).
