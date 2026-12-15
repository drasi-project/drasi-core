# Service standard

This guide states what a service (a `Factory` whose components implement
`PluginService`) must do beyond compiling against the plugin SDK. Services have
rules of their own, about `run` and the work it owns, so they have their own
standard; what a component shares with sources, continuous models and reactions
applies as the [source standard](../sources/STANDARD.md) states it. No
production service plugin exists in this repository; Stockroom's reorder
summary service is the teaching example
([Write services and providers](../../lib/docs/developer-guide/README.md#run-a-service-beside-the-graph)).

A service is a graph component with no data ports. It reads no input and
publishes no output; its work is `PluginService::run`. A definition declares
it under `services`, with no `inputs`, and no component can read it.

## Role and ports

- The metadata declares `ComponentRole::Service` and no ports. The SDK has
  constructors for the data roles only, so build the metadata from one and
  replace its role and ports:
  `FactoryMetadata { role: ComponentRole::Service, ports: Vec::new(), ..FactoryMetadata::source(kind, &schema) }`.
  The SDK refuses a service with a data port.
- The kind is written `<publisher>.service/<name>`, for example
  `acme.service/reorder-summary`. The SDK refuses a kind whose role segment
  is not `service`.
- `Factory::declare` is pure and parses the whole configuration, so a bad
  value is refused when the definition is compiled. A service that keeps no
  state and publishes nothing claims nothing (`request.declaration()`).
- Of the host services, only `activation_credentials` and `credentials` apply
  to a service.

## `run`

- The graph runs `run` in a task it owns, from the start of an activation. It
  drops the future when it pauses or stops the service, and runs `run` again
  when the service resumes or starts again.
- Keep what must survive a pause in the object, not in `run`'s locals, and
  never rely on code after an `.await` in `run` for cleanup: the future can
  be dropped at any `.await`.
- Return `Ok(())` only when the service's work is finished; the service then
  does nothing more in this activation. Return an error for a failure: the
  component fails as any component's processing does.
- `run` is a processing operation, not a lifecycle hook: start, pause, resume
  and stop stay in the lifecycle hooks.

## Lifecycle and owned work

- Every component's six hooks apply: `initialize`, `start`, `pause`, `resume`,
  `stop` and `dispose`, each returning a classified `LifecycleResult`.
  `passive_lifecycle!` implements the hooks of a service whose only work is
  `run`.
- A service that owns workers, listeners or connections beyond `run` keeps
  them in an `ActivationScope` created in `start`: its `pause` waits for every
  worker's `PauseGate`, `resume` releases them, and `stop` joins them within
  the hook's deadline. A dropped `run` future proves nothing about them.
- A service that cannot hold its connections while paused returns
  `unsupported` from `pause`; it never succeeds as a no-op.
- `start` refuses a second start while the service runs.
- `dispose` erases what the service owns outside the graph when it is removed
  with `StateIntent::Erase`, idempotently; a service that owns such state
  declares `Capabilities::erases_owned_state`.

## Configuration and management

- One flat object; lowerCamelCase keys, every field described, unknown fields
  refused, published defaults equal to the parser's.
- Mark each field with `Field::change`: `live` for a setting the running
  service takes, `runtime` for one it must be built again for. A service that
  takes changes while it runs declares `Capabilities::management` with its
  update modes and returns `PluginManagement`.
- Secrets are top-level `Field::secret()` fields.
- `configuration()` returns the configuration the service runs with.

## Errors and observability

- Log through `drasi_plugin_sdk::log`; never install a logger, tracing
  subscriber or exporter.
- Report a recoverable failure as a retryable `LifecycleError`, and a
  configuration the service can never run as a terminal one.

## Tests

There is no conformance kit for services. Each service crate covers:

- the plugin definition validates (`PluginDefinition::new`), with role
  `Service` and no ports;
- `configuration()` round-trips through `create`, and published defaults
  equal the parsed ones;
- the change class of each setting (`drasi_plugin_sdk::testing::change_class`);
- start, `run`, a pause that drops `run` with the object's state kept, resume
  running `run` again, Drain and Abort stops, and every dispose reason with
  the intents it permits (`drasi_plugin_sdk::testing::contexts` supplies the
  contexts);
- a refused second start, and a pause that either gates every owned worker or
  returns `unsupported`.

## Documentation

`README.md` says what the service does and what it owns; `CONFIGURATION.md`
lists every field with its default and an example `services` entry.
