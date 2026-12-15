# DrasiLib seed format

This is the corpus's proposed seed format, including the seed-specific
features in [PLAN.md](PLAN.md), not a claim that every feature is implemented.
The [shipped graph definition](../../../docs/reference/graph-definition.md)
shares its role-qualified kinds and `stateStores`/`stateStore` terminology.

A seed is one YAML file that describes one DrasiLib instance: its components,
the plugin that implements each one, what each component reads, where state
is kept, and each plugin's own settings. A host passes the seed to a new
instance, which builds its graph from it. Applying an edited seed later adds,
updates and removes components to match.

DrasiLib assigns component IDs, reads ports and schemas from the loaded
plugins, creates every connection and the storage plumbing, and checks the
whole seed, including every plugin's settings, before anything runs.

Drasi Server uses the same format: each instance a Server hosts is one seed
(see [Drasi Server](#drasi-server)).

## Layout

```yaml
version: 1                 # required
parameters: {}             # values a host supplies when it applies the seed
instance: {}               # instance settings
defaults: {}               # settings every component inherits
stateStores: {}            # named state stores; `memory` always exists
secretStores: {}           # named secret stores
identityProviders: {}      # named identity providers
sources: {}                # components that bring data in
bootstrapProviders: {}     # components that supply a starting state
continuousModels: {}           # continuous models: components that keep state from their inputs and write changes (a Continuous Query is one)
reactions: {}              # components that act on their inputs outside the graph
services: {}               # components with no data ports
```

Every component section is a map keyed by component name. The section is the
component's role and must match the role its plugin declares. Names are
unique across the file and use letters, digits, `-` and `_` (no dots).

Kinds use `<publisher>.<role>/<name>`: the role is one of `source`,
`bootstrap-provider`, `continuous-model`, `reaction`, `service`, `state-store`,
`secret-store` or `identity-provider`. Publisher and name use lowercase ASCII
letters or digits joined by single hyphens. A plugin is a library that
registers factories for one or more kinds, not a component or a publisher.
A Continuous Query is a continuous model with its `continuous_query` flag
set, not a separate role. See the [identifier grammar](../../../docs/identifiers.md).

```yaml
version: 1
sources:
  orders-db:
    kind: drasi.source/postgres-changes
    bootstrap: {provider: orders-snapshot}
    config:
      host: ${env:PG_HOST}
      database: orders
      user: drasi
      password: ${secret:orders-db-password}
      tables: [public.orders]
bootstrapProviders:
  orders-snapshot:
    kind: drasi.bootstrap-provider/postgres-coordinated-changes
continuousModels:
  late-orders:
    kind: drasi.continuous-model/query
    inputs: [orders-db]
    config:
      query: MATCH (o:orders) WHERE o.status = 'late' RETURN o.id AS id, o.customer AS customer
reactions:
  alerts:
    kind: drasi.reaction/sse
    inputs: [late-orders]
    config: {port: 8081}
```

## Plugin settings (`config`)

`config` holds the plugin's own settings, exactly as the plugin's
configuration schema names them. Each plugin publishes that schema (Drasi
Server returns them from `GET /api/v1/plugins/computation`), and DrasiLib
checks `config` against it before anything runs.

- Keys are lowerCamelCase at every level, as every plugin declares them.
- References (`${env:…}`, `${secret:…}`, …) may appear at any depth.
- A setting the plugin marks as secret must be a `${secret:…}` or
  `${secret-json:…}` reference; a literal, an environment reference or a
  default there is refused.
- Some plugin settings describe the component's place in the graph: its
  output stream, its inputs, whether it bootstraps and whether its storage is
  volatile (`stream`, `inputs`, `bootstrap`, `volatile` in the standard
  plugins). DrasiLib fills them from the seed's component fields; a seed does
  not write them.
- A setting that names other components, as the plugin's schema marks it (for
  example a reaction's `outputs` aliases, `{component: <name>, port: out}`),
  takes component names; DrasiLib resolves them to IDs. Nothing else in
  `config` is read or rewritten.

A Continuous Query is the `drasi.continuous-model/query` continuous model. Its settings are
`query`, `language` (`cypher` or `gql`), `joins`, `middleware`, `result`,
`sourceTransactions`, `recovery` (`strict` or `autoReset`), `publication`,
`outboxCapacity` and `resetConfiguration`:

```yaml
continuousModels:
  busy-rooms:
    kind: drasi.continuous-model/query
    inputs:
      - from: building
        nodes: [Room]
        pipeline: [sensors]
    stateStore: durable
    config:
      query: |
        MATCH (r:Room)-[:HAS]->(s:Sensor)
        WHERE s.occupancy > 10
        RETURN r.id AS room, s.id AS sensor
      middleware:
        - name: sensors
          kind: unwind
          config:
            Room: [{selector: '$.sensors[*]', label: Sensor, key: $.id, relation: HAS}]
      recovery: autoReset
      outboxCapacity: 128
```

## Component fields

These are the graph's settings for a component. Everything else is in
`config`.

| Field | Applies to | Meaning |
|---|---|---|
| `kind` | all | Implementation kind, e.g. `drasi.reaction/log`, or the role-qualified application kind (below). |
| `version` | all | Implementation version, only to choose between loaded versions of `kind`. |
| `id` | all | Fixed UUID, only when something outside the graph refers to the component. Needs `instance.allowExternalComponentIds`. |
| `description` | all | Free text. |
| `autoStart` | all | Start with the instance. Default `true`, or `defaults.autoStart`. |
| `enabled` | all | Default `true`. A component whose `enabled` resolves to false is left out, and so are inputs that name it; use a reference to include a component only when a flag is set. |
| `inputs` | continuous models, reactions; sources that consume | What the component reads. See Inputs. |
| `controlInputs` | any | Components that may send it control notifications (for example pause, resume or a completion signal). |
| `bootstrap` | sources, continuous models, reactions | Where its starting state comes from. See Bootstrap. |
| `stateStore` | stateful components | The state store that keeps its state. Default from `defaults.stateStore`, otherwise `memory`. |
| `identity` | any | An identity provider that supplies its credentials. |
| `streams` | sources, continuous models | Rarely needed: a fixed stream name per output port, e.g. `{out: facilities-db}`, when something outside the graph expects it. |
| `delivery` | reactions | Durable delivery tracking, kept in the reaction's store: `failureScope` (the failure it must survive: `processRestart`, `powerLoss` or `storageLoss`), `maxStreams`, `receiptsPerStream`. |
| `completion` | `drasi.reaction/application` | When an input counts as done: `handled` (the reaction finished acting) or `accepted` (it took ownership). A plugin declares its own. |
| `config` | all | The plugin's own settings. See Plugin settings. |

## Inputs

`inputs` is an ordered list; order is the input's rank. Each entry is:

- `name`: the primary output of component `name`.
- `name.port`: a named output port.
- a map, for options:

```yaml
inputs:
  - shop-db
  - from: delivery-events
    port: out               # same as delivery-events.out
    nodes: [Delivery]       # only these node labels
    relations: [ASSIGNED]   # only these relation labels
    pipeline: [decode]      # the component's middleware (config.middleware), by name, in order
    bootstrap: false        # do not load this input's current state; or {provider: <name>}
    pipe: {capacity: 64}    # delivery between the two components
```

An input's `bootstrap: {provider: <name>}` takes that input's starting state
from a bootstrap provider instead of from the input itself.

An entry can also select several producers: `{select: '*'}` matches every
component whose output this input port accepts, `{select: <kind>}` those of one
plugin kind, and `{select: 'a,b'}` the listed names; `except` removes names.
`select` may be a reference, so a host can choose inputs when it applies the
seed, and `inputs: '*'` is short for `[{select: '*'}]`:

```yaml
inputs:
  - select: ${env:LOG_QUERIES:-*}
    except: [diagnostics]
```

`pipe` sets how a connection delivers. Its `kind` is one of:

- `bounded` (default): a queue of `capacity` entries, default
  `defaults.pipeCapacity`; add `maxBytes` to bound it by size as well.
- `broadcast`: `capacity` and `lagPolicy`, which decides what happens when a
  receiver falls behind: `report` (it fails, saying how much it missed) or
  `skipWithNotification` (the miss is logged and counted, and it keeps
  receiving).
- `qos`: a durable queue kept in `stateStore`, with `capacity`, `maxBytes`,
  `maxEnvelopeBytes` (the largest single entry), and:
  - `retention`: `backpressure` (a full queue makes the producer wait) or
    `pruneOldest` (the oldest entries are dropped; a receiver that still
    needed them sees the gap);
  - `subscriber`: the name the queue keeps data for;
  - `start`: where a new subscriber begins, `earliest`, `latest` or
    `{after: <position>}`; a returning subscriber resumes where it was;
  - `recovery`: makes retries after a failure safe. `kind: admission` accepts
    writes from producers outside the graph (at most `maxProducers`, each
    with `receiptsPerProducer` receipts), so a write retried after a lost
    reply is not added twice; `kind: replay` lets the queue's producer publish
    its outputs again after a restart without duplicating them, keeping
    `receiptCapacity` receipts. `failureScope` is the failure the queue must
    survive (`processRestart`, `powerLoss` or `storageLoss`).

A component with several input ports lists its inputs per port:

```yaml
inputs:
  graph: [configuration, simulator]
  query: [input-configuration, ui-capacity]
```

DrasiLib creates every connection from these lists; there is no connection
list. A reaction cannot be an input.

## Bootstrap

- `inputs` (default): load each input's current state, then follow changes.
- `none`: start empty and follow changes.
- `{provider: <name>}`: load the starting state from a bootstrap provider.
- Add `pipe` to the map form to set the bootstrap connection's capacity
  (default `defaults.bootstrapPipeCapacity`); a map without `provider` means
  `inputs`.

A source can name a provider too: its subscribers' starting state, and a
returning subscriber's catch-up, come from that provider. A coordinated
provider (for example `drasi.bootstrap-provider/postgres-coordinated-changes`) pairs with
its source this way.

An input that keeps no current state by design (for example a mock or counter
source, or an HTTP source without a provider) supplies an empty starting
state. `bootstrap: none` is needed only to skip state an input does keep; an
input that should supply state but cannot is an error.

## State stores and defaults

```yaml
stateStores:
  durable:
    kind: drasi.state-store/rocksdb
    config: {path: ./data/app/index, enableArchive: false, memoryBudgetBytes: 536870912}
  shared:
    kind: drasi.state-store/garnet
    config: {connectionString: "${secret:garnet-url}"}
defaults:
  stateStore: durable                  # one store for everything, or per section:
  # stateStore: {continuousModels: durable, reactions: durable}
  autoStart: true
  pipeCapacity: 64
  bootstrapPipeCapacity: 8
  snapshots: {maxReaders: 16, timeoutMs: 5000}
```

`memory` is always available and is volatile. Any other store names a
state store plugin (`drasi.state-store/rocksdb`, `drasi.state-store/garnet`)
and its `config`, checked against that store's schema like a component's.
A store with `temporary: true` and no `path` gets a fresh directory under the
system's temporary directory at start, deleted at shutdown: data remains
within that run but is empty in the next. It still provides `indexedState`
and `keyValueState`, but no `persistence` claim; a component requiring
persistence cannot use it. These [capability contracts](../../../docs/reference/capabilities.md#state-store-services-and-slot-requirements)
are checked by graph compilation, not the corpus's structural validator.
`kind: drasi.state-store/application` is a store the embedding program
supplies by name. A component's durability follows from its store.

`snapshots` limits readers of a component's current output (the host's
results API and reactions that send current state on connect); its optional
`outputs` list restricts which components' outputs they may read.

## Instance settings

```yaml
instance:
  id: my-app
  allowExternalComponentIds: false
  activationTimeoutMs: 300000
  startupTimeoutMs: 600000
  shutdownTimeoutMs: 60000
  constructionTimeoutMs: 5000
  resourceConstructionTimeoutMs: 30000
  cleanupTimeoutMs: 5000
  feedbackShutdown: false
  telemetry: {profile: basic, tracing: true, metrics: true, sampling: 0.1}
```

The names and defaults are those of DrasiLib's `DrasiLibConfig`. Keep `id`
stable when the instance keeps durable state.

`telemetry` holds DrasiLib's own settings: `profile` (`off`, `basic`, `debug`
or `persistence`; `off` also turns tracing and metrics off), `tracing`,
`metrics`, `excludeMetrics` (substrings), `sampling` (`always`, `never` or a
fraction from 0 to 1), `requireDistributedTracing`, `requirePluginMetrics`,
`requirePluginQueryObservations` and `handledBranchLatency`
(`{maxRecords, maxBytes}`, source-to-reaction timing). Where traces and
metrics are sent is the host's choice.

## Secret stores and identity providers

Both are resource roles, declared separately from graph components:

```yaml
secretStores:
  local:
    kind: drasi.secret-store/file
    config: {path: ./secrets.json}
identityProviders:
  db-login:
    kind: drasi.identity-provider/azure-ad
    config: {tenantId: ..., clientId: ...}
sources:
  shop-db:
    kind: drasi.source/postgres-changes
    identity: db-login
```

`${secret:NAME}` reads the seed's only secret store, or the host's when the
seed declares none; `${secret:<store>/NAME}` names one of several.
`drasi.secret-store/application` and `drasi.identity-provider/application`
name resources supplied by the embedding program, for example a function
that returns credentials.

## Values and references

- `${env:NAME}` and `${env:NAME:-default}` read environment variables. A
  missing variable without a default is an error. `:-` uses the default when
  the variable is unset or empty; `${env:NAME-default}` uses it only when the
  variable is unset, so an empty value is kept (for example to switch a feature off).
- `${env:NAME:-}` is optional: if the variable is unset or empty, the setting
  is left out and the plugin's default applies. As a list item, it removes that
  item, and a list left empty is left out.
- `${env-json:NAME}` and `${secret-json:NAME}` read a JSON-encoded value (a
  quoted string, number, list or object).
- `${env:NAME:+value}` gives `value` when the variable is set and not empty,
  and nothing otherwise; an `enabled` that resolves to nothing is false.
- `${secret:NAME}` reads a secret store (see above). Secrets are never
  logged, shown or stored.
- `${param:NAME}` reads a parameter (below).
- `${seed:dir}` is the directory that contains the seed file, for paths that
  belong with the seed: `${seed:dir}/bootstrap_data.jsonl`.
- A default can contain a reference: `${env:KUBECONFIG:-${env:HOME}/.kube/config}`.
- When a reference is a setting's whole value, the result is converted to the
  type the plugin's schema expects: number, boolean (`true`, `false`, `yes`,
  `no`, `1`, `0`, in any case), one of an enum's values, or a list or object
  parsed from JSON.
- `${param:…}` and `${seed:dir}` are resolved when the seed is applied.
  Environment and secret references are resolved when components are built
  and are stored as references, never as their values. Nothing else is
  substituted, so template text such as `{{after.total}}` and
  `${{after.total}}` stays literal; write `$${` for a literal `${`.
- Relative paths are relative to the host's working directory.
- YAML anchors and aliases share repeated settings.

## Parameters

A seed meant to be reused (a template) declares its parameters, and settings
refer to them with `${param:NAME}`:

```yaml
parameters:
  TEMP_THRESHOLD:
    default: 25
    description: Temperature threshold in °C
continuousModels:
  high-temp-alert:
    kind: drasi.continuous-model/query
    inputs: [sensor-feed]
    config:
      query: MATCH (s:SensorReading) WHERE s.temperature > ${param:TEMP_THRESHOLD} RETURN s.temperature
```

A parameter's value comes from the host when it applies the seed, otherwise
from the environment variable of the same name, otherwise from its `default`. A
parameter without a default is required.

## Application components

`kind: drasi.<role>/application`, with the component's actual role, declares
a component that the embedding program supplies
at startup, by name, instead of a plugin: for example a source it pushes
changes into, or a reaction that calls back into the program. The seed still
declares its role, inputs and graph settings, so the graph is complete and
checked; its `config` is not checked. Plugins compiled into the program
register their own kinds (for example `stockroom.source/file`) and are used like any
other plugin.

A program that runs several separate graphs uses one seed per instance.

## Services

`services` holds components with no data ports: they are started, stopped,
configured and stored like other components, and may take `controlInputs`, but
nothing reads from them and they read nothing.

## Derived by DrasiLib

The seed never declares these; DrasiLib works them out from the seed and the
loaded plugins:

- every connection, its port shapes and schemas, and stream names (unless
  `streams` fixes one);
- the plugin settings that describe a component's place in the graph
  (`stream`, `inputs`, `bootstrap`, `volatile`);
- the storage plumbing each component needs: its processing storage, the
  saved positions of a source's subscribers, query catalogs, delivery
  tracking for reactions with `delivery`, output snapshot readers and the
  resolvers for references;
- the current results and live changes of every continuous model, served to the
  host's results APIs (no outlet component is needed).

## Checked before anything runs

Unknown names; components in the wrong section for their plugin's role (for
example a reaction as an input); unknown ports; cycles; bootstrap choices an
input cannot satisfy; unknown component names in plugin settings that name
components; unknown stores, secret stores, identity providers and
middleware names; duplicate names; undeclared parameters; plugin settings that
fail the plugin's schema; and secret settings that are not secret references.

## Drasi Server

A Drasi Server configuration file keeps the Server's own settings (address
and port, logging, UI, plugin installation and registries, hot reload, CORS
and telemetry exporters) and lists the instances it hosts. Each instance is a
seed, written inline or kept in its own file:

```yaml
host: 0.0.0.0
port: 8080
instances:
  - seed: ./orders.seed.yaml
  - id: inventory          # an inline seed; `id` is its instance.id
    sources: {...}
    continuousModels: {...}
```

## Schema

[`seed.schema.json`](seed.schema.json) is a JSON Schema (draft 2020-12) for
this format. It checks each file's structure: section and field names, value
types, the allowed values listed above, and that each `${...}` reference is
written correctly. `tools/validate.py` then checks what refers to what (input
names, stores, providers, middleware names, cycles and parameters).

The base schema accepts any `config` object. `tools/plugin_schema.py` combines
it with the configuration schemas of a set of plugins (for example those a
Drasi Server has loaded) into one schema that also checks each component's
and store's `config` for its `kind`, including which settings are secret.

Editors that use the YAML language server, such as VS Code with the YAML
extension, check and complete a seed as you type when its first line names the
schema, for example `# yaml-language-server: $schema=../../seed.schema.json`
(a path relative to the seed, or a URL), or when the editor's `yaml.schemas`
setting maps the schema to the seed files.

## Not in a seed

Host settings (see Drasi Server), and which plugin libraries are loaded: a
seed names implementations only.
