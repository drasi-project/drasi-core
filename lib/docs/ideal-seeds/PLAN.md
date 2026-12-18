# Plan: seed a DrasiLib instance from a seed file

This proposal retains the corpus's seed-specific design. The
[current graph definition](../../../docs/reference/graph-definition.md)
documents the shipped API; this terminology alignment does not add the
proposed seed APIs or change their schema.

## Summary

A host passes one [seed](FORMAT.md) to a new DrasiLib instance; DrasiLib
checks it, including every plugin's settings, and builds the graph. Applying
an edited seed later changes the instance to match. Drasi Server uses the
same format for every instance it hosts.

Most of the machinery exists: factories resolve kinds, plugins publish
configuration schemas, configuration values carry references at any depth,
and `apply_desired_state` already diffs and migrates a desired graph. What is
missing is the seed itself and the step that turns it into DrasiLib's desired
state. The activities, most disruptive first:

1. **Make Continuous Queries plain continuous models in the configuration.**
   Remove the separate query-recipe path so a seed compiles every continuous model
   the same way.
2. **Shared seed types, parser and generated schema** in `drasi-contracts`.
3. **Seed compiler** in DrasiLib: seed → `DesiredInstance`, including the
   derived plugin settings and storage plumbing.
4. **Builder and apply APIs**: seed a new instance; apply an edited seed.
5. **Plugin schema catalogue**: one command that writes the combined schema
   for the loaded plugins.
6. **Drasi Server**: each instance is a seed; retire Server's own graph forms
   and compiler.
7. **Examples, tutorials and docs** move to seeds.

Not in this plan: the larger graph definition work (CW-125: configuration
change journal, export, migration manager changes).

## Starting point

| Need | What exists | Where (drasi-core unless noted) |
|---|---|---|
| Kind → factory | `FactoryRegistry::get_by_name(name, version)`; unambiguous match only | `lib/src/graph/engine/topology.rs:188` |
| Plugin config schemas | Every plugin declares its fields (type, required, secret, nested members, limits); rendered as JSON Schema | `components/plugin-sdk/src/metadata.rs`; `components/host-sdk/src/plugins/factory/requests.rs:313` |
| Fields that name components | Schema constraints mark them | `components/contracts/src/component/configuration_constraint.rs:102` (`output_aliases`), `:115` (`query_inputs`) |
| References in config | `ConfigurationValue::{Literal, Reference, Fallback, Object, Array}`; Host converts `${NAME}`, `${NAME:-default}` and secret objects at any depth | `lib/src/graph/engine/specification.rs:38`; `components/host-sdk/src/management/references.rs` |
| Desired state and migration | `DesiredInstance` v3 (topology, `queries`, `retirement`); `apply_desired_state` diffs by component ID | `lib/src/management/mod.rs:108`, `:574` |
| Seed once | `initialize_if_absent(_with)` on the Redb store only | `components/config_stores/redb/src/configuration.rs:93` |
| State stores and plumbing recipes | Host recipe kinds: `memoryStateStore`, `stateStore`, `queryCatalog`, `sourceProgress`, `processing`, `deliveryReaction`, `outputSnapshots`, `qos`, `sharedQos`, `secretStore`, `identityProvider`, `configuration`, … | `components/host-sdk/src/management.rs` |
| Instance settings | `DrasiLibConfig` (camelCase, `*TimeoutMs`; in progress, uncommitted) | `lib/src/config/schema.rs:234` |
| A graph authoring compiler | Drasi Server's readable graph (`computation.graph`) resolves kinds through factories | `drasi-server/src/computation/authoring.rs` |

Seed-specific features identified by this proposal for activity 3:
`${env:NAME-default}`, `${env:NAME:+value}`, optional `${env:NAME:-}`,
references inside a default, and references inside a longer string (all need
new `ConfigurationValue` forms or apply-time resolution); `enabled` and
`select` (evaluated when the seed is applied); `temporary` stores.

## 1. Make Continuous Queries plain continuous models in the configuration

A Continuous Query is a continuous model: anything a query does, any continuous model can do. Today
queries also have their own configuration path, which a seed must not need.

- Remove `DesiredInstance.queries` (`QueryRecord`), `DrasiLibConfig.queries`,
  `QueryConfig`/`QuerySettings`, the builder's `with_query`, and the query
  assembly (`lib/src/graph/runtime/query_assembly`). A query is a
  `drasi.continuous-model/query` component like any other.
- Generate the plumbing the assembly adds today (query catalog, source
  progress, results outlet, output snapshots) for any continuous model whose
  factory declares it needs them, not by query kind.
- Give the query one `outboxCapacity` default: DrasiLib's query construction
  defaults to 1000 (`lib/src/graph/query/construction.rs:140`), the query
  plugin's schema to 1.
- Retire the queue knobs that only configured queries have
  (`priorityQueueCapacity`, `dispatchBufferCapacity`, `dispatchMode`, and
  their `DrasiLibConfig` defaults); pipe capacities bound every input.
- Bump `DESIRED_INSTANCE_VERSION`; earlier records are refused, not migrated.

Done when no code path depends on a component being a query, and the query
plugin's tests pass through the generic path.

## 2. Shared seed types, parser and generated schema

- `Seed` and its element types in `drasi-contracts`, so Drasi Server, tools and
  DrasiLib share them: camelCase, `deny_unknown_fields`, `config` as a JSON
  value.
- Parse YAML (with an explicit depth limit) and apply `${param:…}` and
  `${seed:dir}`; parameters come from the host, then the environment, then
  their defaults.
- Generate `seed.schema.json` from the Rust types (`schemars`), commit it, and
  fail a test when it drifts. The generated schema replaces the hand-written
  one; `tools/validate.py` checks stay until activity 3 covers them.
- Every seed in `ideal-seeds/` parses.

## 3. Seed compiler

Input: a parsed seed, the factory registry and the resource resolver. Output:
a normalized `DesiredInstance`.

1. Resolve each `kind`/`version` through the registry; refuse a kind in the
   wrong section for its factory's role, and an unknown kind (except
   the corresponding `drasi.<role>/application` kind).
2. Turn `config` into `ConfigurationValue`s: environment and secret
   references (at any depth, with defaults), and the new forms listed above.
   Validate against the factory's schema; refuse non-secret values at secret
   positions.
3. Fill the derived settings (`stream`, `inputs`, `bootstrap`, `volatile`)
   from the seed's inputs, bootstrap and store. Plugins mark these fields in
   their schema, as `query_inputs` already does, so the compiler and the
   combined schema know them without a fixed list.
4. Resolve component names inside `config` for fields whose constraint says
   they name components (`output_aliases`, `query_inputs`).
5. Build relationships from `inputs` (ports through the factory's primary
   ports, pipes, per-input bootstrap), bootstrap providers, `controlInputs`;
   expand `select`/`except` and drop components whose `enabled` is false.
6. Turn stores, secret stores and identity providers into resources, and add
   each component's plumbing resources. The recipe kinds belong to the host,
   so the resolver supplies them through a new
   `ManagementResourceResolver` method (open question 2).
7. Assign IDs: keep pinned `id`s (with `allowExternalComponentIds`), match
   names against the current configuration, allocate new IDs otherwise.
8. Run `DesiredInstance::normalized()`.

Done when every `ideal-seeds/` seed whose kinds drasi-core provides compiles
against the real factories, and each refusal in FORMAT.md's "Checked before
anything runs" has a test.

## 4. Builder and apply APIs

- `DrasiLibBuilder::with_seed(seed)`: compile and accept only when the
  configuration store holds no configuration for the instance; otherwise the
  stored configuration wins and the seed is ignored with a log entry. Move
  `initialize_if_absent` into the `ConfigurationSession` trait so the memory
  store has it too.
- `DrasiLib::apply_seed(seed)`: compile against the current configuration and
  pass the result to `apply_desired_state`; components keep their IDs by
  name, and omitted components are removed.
- `Seed::from_path` sets `${seed:dir}`; `Seed::from_yaml` for text.
- `instance` settings: see open question 1.

## 5. Plugin schema catalogue

- A Host SDK function, and a Drasi Server command, that write the
  configuration schemas of the loaded plugins (including state stores,
  secret stores and identity providers) as one catalogue, keyed by kind and version.
- A Rust version of `tools/plugin_schema.py` that combines the catalogue with
  the seed schema, so editors check plugin settings as they are typed.
- Publish the remaining opaque nested settings (HTTP source `cors` and
  `mappings`, database TLS objects; Source X-03).

## 6. Drasi Server

- Each entry in `instances` is a seed, inline or `seed: <path>`; the Server
  keeps only its own settings (FORMAT.md, "Drasi Server").
- Retire `computation.definition`, `computation.graph` and
  `src/computation/authoring.rs`; the REST API accepts seeds and seed
  fragments for its create and update endpoints.
- Produce OpenAPI from the generated seed schema.
- Convert `config/`, `examples/` and `solutions/`; the converted seeds in
  `ideal-seeds/drasi-server/` are the starting point (their plugin settings
  still need the plugins' current names).

## 7. Examples, tutorials and docs

- Host SDK: replace the 1,500-line stored `DesiredInstance` in
  `components/host-sdk/examples/source-query-reaction.yaml` with a seed.
- drasi-core examples that build a graph from configuration use seeds; the
  developer guide's configuration chapter and `managed-configuration.md`
  describe seeds.
- learning-drasi-server tutorials and test-infra move to seeds.
- `ideal-seeds/` then becomes the test corpus for activity 3, and the
  converter retires.

## Open questions

1. **Instance settings.** Should `instance` be exactly `DrasiLibConfig`
   (without queries), and does it apply at every build or only when the seed
   initialises the instance? Builder calls would override it either way.
2. **Where storage and plumbing recipes come from.** Options: (a) a
   `ManagementResourceResolver` method that turns a store or a component's
   plumbing need into the host's recipe (recommended: DrasiLib stays free of
   recipe kinds); (b) DrasiLib defines the recipe kinds; (c) the compiler
   lives in the Host SDK.
3. **Reference forms.** Keep all the forms FORMAT.md lists (they need new
   `ConfigurationValue` variants or apply-time resolution, which stores the
   resolved value), or drop the unset-only, presence and nested forms.
4. **Secret stores in the seed.** Declaring them in `secretStores` lets a seed
   be self-contained; the alternative is host-only secret stores.
5. **Application components.** How the program supplies them: by component
   name at build, as today's binding tokens, or both.
