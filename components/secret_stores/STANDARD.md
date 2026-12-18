# Secret store standard

This is the definitive guide to writing a secret store: a
`SecretStoreFactory` and the `SecretStore` it creates. It applies to every
crate in this directory. It states the types you use, the rules you must
follow and what the Host and DrasiLib do around your code. The file secret
store (`drasi-secret-store-file`, `file/`) is the reference implementation;
every example below is taken from it. The developer guide teaches the same
material as a tutorial in
[Write a secret store](../../lib/docs/developer-guide/README.md#write-a-secret-store).

In these rules, MUST and MUST NOT are requirements, SHOULD is the default
you need a reason to depart from, and MAY is a permitted choice.

## What a secret store is

A secret store is a resource, not a graph component
([Know the resource roles](../../lib/docs/developer-guide/README.md#know-the-resource-roles)).
It resolves one named secret at a time into a string. Its only users are the
`${secret:…}` and `${secret-json:…}` references in the configuration of
components and identity providers: the Host resolves each one with one
request when it builds the component or identity provider that holds it. A secret store has no ports, no
lifecycle hooks, no Host services and no state, and there is no call that
lists secrets.

The Host constructs a secret store for a `secretStores` entry of a graph
definition (or for a named host instance,
`HostManagementResources::with_provider_instance`), opens it once, sends it
requests and closes it once. Every call crosses the plugin ABI's `providers`
extension, whether the plugin is linked statically or loaded as a library.

A program can also supply its own resolver object for an entry of kind
`drasi.secret-store/application` (`ApplicationProvider::SecretStore` in the
Host SDK). That object is not a plugin, and this standard does not cover it.

## Types and functions

A secret store crate uses `drasi-plugin-sdk` for Drasi interfaces. Shared
protocol and authentication libraries are allowed, preserving
[plugin dependency isolation](../PLUGINS.md#plugin-dependencies). Import each
item by the path below.

| Item | Path | What it is for |
|---|---|---|
| `SecretStoreFactory` | `drasi_plugin_sdk` | The factory. Required: `metadata`, `create`. Optional: `validate` (the default accepts everything). |
| `SecretStore` | `drasi_plugin_sdk` | The secret store (`#[async_trait]`). Required: `get_secret`. Optional: `open` and `close` (the defaults do nothing). |
| `SecretValue` | `drasi_plugin_sdk` | A resolved value. `SecretValue::new` refuses one over 64 KiB with `invalid`. It has no `Display`, and its `Debug` prints `SecretValue([REDACTED])`. |
| `ProviderError`, `ProviderErrorReason` | `drasi_plugin_sdk` | A failed request: `ProviderError::not_found`, `denied`, `invalid` or `unavailable`, with a message. Only `unavailable` is retryable. |
| `ProviderCreateRequest` | `drasi_plugin_sdk` | One construction: `implementation`, `configuration_version`, the resolved `configuration` (its `Debug` is redacted) and the `scope`. |
| `ProviderScope` | `drasi_plugin_sdk` | Where the secret store is built: `instance`, `graph` (for a graph-owned resource) and `resource`. |
| `ProviderFactoryMetadata`, `ResourceRole` | `drasi_plugin_sdk` | The factory's declaration: `ProviderFactoryMetadata::new(implementation, ResourceRole::SecretStore, configuration_version, &schema)`, which declares the role's lists (`KindCapabilities::secret_store()`). `with_max_concurrency` (1 to 64, default 16) bounds concurrent requests. |
| `implementation` | `drasi_plugin_sdk` | Version `"1"` of a kind: `drasi_plugin_sdk::implementation(FILE_KIND)`. |
| `ProviderFactory` | `drasi_plugin_sdk` | Wraps the factory for a plugin definition: `ProviderFactory::SecretStore(Arc::new(factory))`. |
| `PluginDefinition` | `drasi_plugin_sdk` | `PluginDefinition::new_with_providers(id, version, providers)`, or `with_providers(providers)` on a definition that also has component factories. |
| `export_plugin!` | `drasi_plugin_sdk` | Exports the definition as the library's C entry points. |
| `Schema`, `Field`, `ValueType` | `drasi_plugin_sdk::config` | The published configuration schema: `Field::new(name, type, required, description)`, `.default`, `.change`, `.secret`. |
| `KindCapabilities` | `drasi_plugin_sdk::contracts` | The kind's capability lists; `KindCapabilities::secret_store()` is the secret store's. |
| `ChangeClass`, `FingerprintChange` | `drasi_plugin_sdk::contracts` | Change marks (`Field::change`) and the result of `Fingerprints::change_from`. |
| `ConfigurationRefusal` | `drasi_plugin_sdk::contracts` | A refusal of one setting: `ConfigurationRefusal::at(field, message)` or `ensure(condition, field, message)`. |
| `secret_store_conformance`, `ProviderUnderTest` | `drasi_plugin_sdk::testing` (SDK feature `test-support`) | The conformance kit, and a secret store created through the exported ABI for your own tests. |

You do not check secret names yourself: the SDK refuses a name that is empty,
longer than 1,024 bytes or contains a control character, with `invalid`,
before `get_secret` runs.

## Lifecycle

Each step in order, what runs it and what the secret store does there.

| Step | Who calls it, and when | What the secret store must do | What it must never do |
|---|---|---|---|
| `plugin()` | The Host, when it registers the library (`PluginLibrary::from_definition(plugin()?)`, or through `export_plugin!` when it loads the library). The SDK validates the metadata here. | Return the definition. | Perform I/O or read the environment. |
| `metadata()` | The SDK, when the definition is built. | Return the same constant declaration every time. | Read configuration, the environment or the clock. |
| Schema check | The SDK, before every `validate` and `create`. | Nothing: it refuses unknown keys, wrong types and missing required fields from the published schema. | — |
| `validate(request)` | The Host when it checks an entry (only when every value is a literal, and with a placeholder scope), and the SDK again before every `create`. | Check every rule the schema cannot express and refuse with a `ConfigurationRefusal` naming the setting. | Perform I/O, read the scope or keep anything. |
| `create(request)` | The Host when it builds the resource: when its graph starts, and again after its entry changes. Environment references in the configuration are resolved by then. | Parse the configuration and return the secret store. | Perform I/O, read the clock, connect, or start a task. |
| `open()` | The Host, once, immediately after `create` and before any request. It holds every request permit, and the 30-second deadline applies. | Do the readiness I/O: read the file, connect, authenticate. Fail with a `ProviderError`. | Run longer than the deadline, or leave a partial state that a request could see. |
| `get_secret(name)` | The Host, once for each reference, when it builds the component that holds it. Concurrently, up to `max_concurrency`; each request is bounded by the 30-second deadline and its future is dropped when the deadline passes. | Return the value, or fail with a `ProviderError`. Be cancel-safe, and bound each backend call well inside the deadline. | Log, cache to disk or otherwise keep the value outside memory; serve names its configuration does not cover. |
| `close()` | The Host, once, when the resource is retired (the graph stops, the entry changes or is removed), after every in-flight request has finished. A failed `open` is followed by `close`. | Release connections and files. | Expect another request: every later request fails as closed. |

Around these steps:

- A failed `open` fails the resource's construction, as retryable when the
  reason is `unavailable` and as terminal otherwise.
- A panic in any call damages the secret store: every later operation except
  `close` fails as panicked, and the Host reports `provider panicked`. Return
  an error instead (the crate root lints of the root `AGENTS.md` apply).
- The SDK refuses a request that arrives before `open` succeeds, so a secret
  store never answers one. A store whose state `open` builds still answers a
  missing state with `unavailable` rather than panicking. The file secret
  store keeps no state: its `open` only checks that the file can be read and
  parsed, so a wrong path fails the construction.
- A changed entry builds the secret store again and recreates its users
  with their data kept ([Changes to the entry](#changes-to-the-entry)).

## Declaration

- The kind is `<publisher>.secret-store/<name>`; this repository publishes
  `drasi.secret-store/<name>`. The SDK refuses a kind whose role segment is not
  `secret-store` (`FILE_KIND` in `file/src/lib.rs`).
- The factory MUST return
  `ProviderFactoryMetadata::new(implementation(kind), ResourceRole::SecretStore, CONFIGURATION_VERSION, &config::definition())`
  (`FileSecretStoreFactory::metadata`, `file/src/lib.rs`).
- The kind's lists MUST provide `secrets` and nothing else:
  `KindCapabilities::secret_store()`, which `ProviderFactoryMetadata::new`
  declares for the role, so the factory sets no lists of its own
  (`FileSecretStoreFactory::metadata`). The SDK refuses lists whose
  `provides` differ when the plugin is defined. A provider's only site is itself
  (`ProviderFactoryMetadata::kind_sites`). DrasiLib gives every secret store
  resource `secrets` by its role and checks that each component with a
  secret reference can see one.
- `max_concurrency` SHOULD stay at 16. Lower it with
  `ProviderFactoryMetadata::with_max_concurrency` when the backend cannot
  serve 16 requests at once. No secret store in this directory changes it.
- Mark every setting `runtime` (`Field::change(ChangeClass::Runtime)`): a
  secret store keeps no data, so a change only builds it again
  ([Changes to the entry](#changes-to-the-entry)). The SDK
  computes the fingerprints from the marks
  (`ProviderFactoryMetadata::fingerprints`); leave `fingerprint_version` at 1
  ([fingerprints and change marks](../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

## Changes to the entry

DrasiLib plans a changed `secretStores` entry as it plans a changed
component, from the change of the entry's fingerprints
(`HostManagementResources::plan_update` and `provider_change`,
`components/host-sdk/src/management.rs`; `resource_update_plan`,
`lib/src/graph/engine/update_plan.rs`). The fingerprints are computed with
`ProviderFactoryMetadata::fingerprints` over the stored entry: a reference
counts as its written text and a `Field::secret()` value as a placeholder,
so a changed value behind an unchanged reference is not a change of the
entry.

A secret store keeps no data, so the mark of a setting does not change the
plan; every change rebuilds it:

| What changed | Fingerprint change | Plan |
|---|---|---|
| A `runtime` setting | runtime | Recreate, users keep their data |
| A `state` setting, or an unmarked one (unmarked counts as `state`) | state | Recreate, users keep their data |
| A `live` setting, which enters no fingerprint | none | Recreate, users keep their data |
| Another kind, implementation version or configuration version, another named host instance, or a switch between a factory entry and a host instance | state | Recreate, users keep their data |

So every change of the entry has one plan, Recreate with Preserve, and is
never refused for discarding data: a secret store holds none. What happens:

1. The Host closes the old secret store and builds a new one from the new
   entry (`create`, then `open`).
2. DrasiLib recreates, with their data kept, every created component that
   uses it: each component whose configuration holds a `${secret:…}` or
   `${secret-json:…}` reference that resolves through it. It also recreates
   the users of any resource that depends on it (an identity provider whose
   own configuration references the secret store, and the components bound
   to that provider).
3. Each user's factory must accept Recreate with Preserve
   (`validate_update_plan`); a user that refuses it, a user with an
   unfinished accepted update, or a user not built by a factory refuses the
   whole change (`lib/src/management/runtime/update_planning.rs`).
4. Each recreated user resolves its references again through the new secret
   store when it is built, so it reads the values the backend holds then.

Because the plan does not depend on the mark, the mark only states what a
change means; mark every setting `runtime`, as [Declaration](#declaration)
says. The planning is tested in
`provider_recipes::a_changed_provider_entry_is_planned_from_its_fingerprints`
(`components/host-sdk/tests/provider_recipes.rs`), which covers the file
secret store.

## Configuration

- The configuration MUST be one flat object of lowerCamelCase keys; the SDK
  refuses any other key when the definition is built. Every field MUST be
  described, and the SDK refuses an undescribed one. A field's published
  default MUST equal the default the parser applies.
- Unknown keys are refused by the published schema (`Schema::new` refuses
  them unless `allow_additional` is called; do not call it). A serde
  configuration type MUST also carry `#[serde(deny_unknown_fields)]`.
- Put the schema in `config.rs` as `definition()`, and the parsed
  configuration in `<Name>SecretStoreConfig` with one `parse` that both
  `validate` and `create` call, so they cannot disagree
  (`config::definition` and `FileSecretStoreConfig::parse`,
  `file/src/config.rs`).
- `validate` MUST be pure and MUST refuse each rule the schema cannot express
  with a `ConfigurationRefusal` naming the setting. The file secret store
  refuses a blank `path` with `ConfigurationRefusal::at("path", …)`. The
  refusal crosses the ABI with its setting, and DrasiLib refuses the
  definition at `secretStores.<name>.config.path`.
- A secret store's own configuration MUST NOT need a secret reference: secret
  stores are built before, and independently of, each other. It may use
  environment references (`${env:NAME}`, `${env-json:NAME}`), and the Host
  refuses any other reference there.
- Mark a credential the secret store needs for its backend (a token, a
  password, a client key) as a top-level `Field::secret()` field. A definition
  then accepts only `${env:NAME}` there: a literal, a default or a parameter
  is refused, and the value never enters a fingerprint. No secret store in
  this directory has such a field yet.
- The request's `scope` says where the secret store is built: a graph-owned
  entry has `instance`, `graph` and its resource ID (`secret-store/<name>`), a
  host instance has `host` and its name. A secret store that partitions a
  shared backend by scope MUST derive the partition in `create`, never in
  `validate`, which the Host calls with a placeholder scope (`instance`
  `validation`, `resource` `provider`). No secret store in this directory
  reads the scope.

## Resolving secrets

How a reference reaches the secret store:

1. A component's `config` names a secret with `${secret:NAME}` or
   `${secret:<store>/NAME}`, and `${secret-json:…}` for a JSON value, always
   as the whole value of a setting
   ([values and references](../../docs/reference/graph-definition.md#values-and-references)).
   `${secret:NAME}` needs exactly one secret store in the definition; with
   several, the reference names its store.
2. DrasiLib stores the reference, never a value. Checks, `declare`, previews
   and fingerprints see the reference as a placeholder.
3. When the Host builds the component, it sends the secret store one request
   for `NAME`. With `secret-json:` it parses the returned string as JSON and
   fails the build, without the value, when the string is not JSON.

The rules for `get_secret`:

- It MUST resolve exactly the name it is given. There is no listing, no
  wildcard and no default value. A name that does not exist MUST fail
  `notFound`.
- It MUST return the value as `SecretValue::new(value)`, the stored text
  unchanged. A JSON secret is returned as its JSON text: the Host parses it.
- It never learns which component asked: the request carries only the name.
  Confine the secret store to what its configuration names (one file, one
  vault path, one key prefix), so that a definition can reach only those
  secrets. The file secret store serves exactly the names in its file.
- Values the secret store keeps in memory MUST NOT be reachable through
  `Debug`: hold them as `SecretValue`, or in a type without a `Debug`
  derive. `FileSecretStore` keeps no value between requests
  (`file/src/store.rs`).

Caching and rotation:

- The Host caches nothing, and every reference is resolved again each time a
  component is built. What the secret store caches is its own choice, and its
  `README.md` MUST say which it is:
  - read the backend at every request, so a changed value is used the next
    time a component is built, with no rebuild of the secret store
    (`drasi.secret-store/file`, `FileSecretStore::get_secret`); or
  - read it once at `open` and serve from memory, so a changed value is used
    only after the secret store is built again. No secret store in this
    directory does.
- A secret store that reads at every request MUST keep the read cancel-safe
  (a dropped request changes no state) and bounded inside the deadline, and
  MUST report a backend that has become unreachable or unusable at that
  request, with the reason of [Errors](#errors). The file secret store gives
  each read `READ_TIMEOUT` (10 seconds) and at most `MAX_FILE_BYTES` (4 MiB)
  (`FileSecretStore::read`, `file/src/store.rs`).
- A secret store that caches values with an expiry owns that expiry.

## What is never logged or stored

- A resolved value MUST NOT appear in a log record, an error message, a
  metric, or a `Debug` or `Display` rendering. The same holds for the value
  of a `Field::secret()` setting and for backend content that may hold
  secrets (a file's text, a response body).
- A secret store keeps values only in memory: it MUST NOT write a value, or
  a cache of values, to a file or any other store. DrasiLib keeps only
  references in its stored configuration, exports and inspection, and never
  makes a secret permanent, so the stored state never holds a resolved
  value.
- Report a parse failure by position, never by quoting: a JSON parser's own
  message quotes the offending value. `FileSecretStore::read` reports only the
  line and column (`file/src/store.rs`).
- A secret's name and the secret store's non-secret settings (a file path)
  MAY appear in messages; the Host's own messages name the secret too.

## Errors

Every failure of `open`, `get_secret` and `close` MUST be a `ProviderError`;
return it with `?` (the SDK finds it in the `anyhow::Error` of `open` and
`close`). A plain `anyhow::Error` reaches the Host without a reason, which
it reports as `failed`.

A failed request fails the build of the component that holds the
reference; a failed `open` fails the construction of the secret store. The
Host classifies each failure by its reason:

| Situation | Reason | Classification |
|---|---|---|
| The secret does not exist | `notFound` | Terminal |
| The backend refuses access | `denied` | Terminal |
| A malformed request, or backend content the secret store cannot use (a file that is not a JSON object of strings) | `invalid` | Terminal |
| The backend cannot be reached (a missing or unreadable file, a refused connection, the store's own timeout) | `unavailable` | Retryable |
| The 30-second deadline passes | (the Host's own `unavailable`) | Retryable |
| More requests than `max_concurrency` | (busy, from the SDK) | Retryable |

- Classify a failure that can pass on its own as `unavailable`, and every
  other failure by its cause. The file secret store fails `open`, and each
  request, with `unavailable` for a missing or unreadable file or a read
  past its timeout, and `invalid` for content over its size bound or not a
  JSON object of strings (`FileSecretStore::read`).
- Messages are bounded to 4,096 bytes when they cross the ABI.
- The Host logs the message of a failed `open`, request or `close` only at
  debug level, on target `drasi::providers`. The error it returns carries
  only the reason: `provider <kind> could not be opened: <reason>`, `secret
  store <resource> could not resolve <name>: <reason>` and `provider <kind>
  did not close cleanly: <reason>`.
- The messages of `validate` and `create` reach the caller as written, with
  no redaction. A `validate` refusal that names its setting crosses the
  providers extension structured, and DrasiLib refuses the definition at
  that setting ([What is never logged or stored](#what-is-never-logged-or-stored)).

## Observability

- A secret store need not log. If it does, it logs through the `log` facade
  and names its resource (`ProviderScope::resource`) in the text, because it
  runs outside any component's telemetry scope. No secret store in this
  directory logs.
- Report failures as `ProviderError` values, not as log records: the Host
  logs each one once.

## Packaging

- Name the package `drasi-secret-store-<name>`; the SDK refuses a kind of
  another role in it (`check_package_role`). Declare
  `[package.metadata.drasi-plugin]` with `abi-version` and `name`
  (`secret-store-<name>`), `crate-type = ["lib", "cdylib"]`, a
  `dynamic-plugin` feature and `[lints] workspace = true`
  (`file/Cargo.toml`).
- `lib.rs` holds the kind constant (`<NAME>_KIND`, the kind's name in upper
  snake case: `FILE_KIND`), `PLUGIN_ID`, `CONFIGURATION_VERSION`,
  `plugin()`, the export and the factory; `config.rs` the configuration;
  `store.rs` the secret store, which stays private to the crate; tests in
  `tests.rs` (`file/src/`).
- `plugin()` MUST return
  `PluginDefinition::new_with_providers(PLUGIN_ID, env!("CARGO_PKG_VERSION"), vec![ProviderFactory::SecretStore(…)])`,
  or add the factory with `with_providers` to a definition with component
  factories.
- Export it with `export_plugin!(plugin())` under
  `#[cfg(feature = "dynamic-plugin")]` only. A secret store loads statically
  (`PluginLibrary::from_definition`) or as a library, through the same
  `providers` extension.
- The crate root carries the no-panic lint attributes of the root
  `AGENTS.md`.

## Tests

Each secret store crate MUST cover:

- the conformance kit,
  `drasi_plugin_sdk::testing::secret_store_conformance(plugin()?, kind, configuration, cases)`,
  with present and missing names. Through the exported `providers`
  extension, it checks camelCase keys, a refused second `open`, each case's
  value or `notFound`, redaction, refused oversized and invalid names, `busy`
  beyond the declared concurrency, and closed after `close`
  (`file_store_passes_secret_store_conformance`, `file/src/tests.rs`);
- `open` failures for an unreachable and a malformed backend, each with its
  reason, and messages that carry no value or content
  (`testing::ProviderUnderTest`;
  `unreadable_or_invalid_files_fail_open_without_their_content`);
- for a secret store that reads at every request, that a value changed in
  the backend is returned by the next request
  (`a_changed_file_is_read_by_the_next_request`), that a backend that becomes
  unreachable or unusable fails the request with its reason and no content
  (`request_failures_keep_their_reason_and_hide_the_file`), and that a
  stalled read fails `unavailable` at the store's own bound
  (`a_stalled_read_fails_unavailable_within_its_timeout`);
- each `validate` refusal naming its setting (`refusals_name_the_path`), and
  schema refusals of a missing, blank and unknown key;
- the change class of each setting, with `ProviderFactoryMetadata::fingerprints`
  and `change_from` (`a_new_path_rebuilds_the_store`);
- the kind's lists: exactly `secrets` provided, valid at the kind's sites
  (`every_store_provides_secrets`);
- for a secret store with a `Field::secret()` setting, that no message carries
  its value.

## Documentation

- `README.md` says what the secret store reads, when it reads it, what it
  caches, and when a changed value takes effect.
- `CONFIGURATION.md` lists every field with its type, default and change
  class, the failure reasons, and an example `secretStores` entry with a
  component that references it.

## Checklist

Declaration and packaging

- [ ] The package is `drasi-secret-store-<name>`, with
      `[package.metadata.drasi-plugin]` (`abi-version`, `name`),
      `crate-type = ["lib", "cdylib"]`, a `dynamic-plugin` feature and
      `[lints] workspace = true`, and uses `drasi-plugin-sdk` for Drasi
      interfaces; any shared helper preserves plugin dependency isolation.
- [ ] The kind is `<publisher>.secret-store/<name>`, built with
      `implementation(kind)`, and the metadata uses
      `ResourceRole::SecretStore`.
- [ ] The kind's lists provide exactly `secrets`.
- [ ] `max_concurrency` is 16, or lowered for a stated backend limit.
- [ ] `plugin()` uses `new_with_providers` (or `with_providers`), and
      `export_plugin!` is gated behind `dynamic-plugin`.
- [ ] The files are `lib.rs`, `config.rs`, `store.rs` and `tests.rs`; the
      secret store type is private to the crate; the crate root carries the
      no-panic lints.

Configuration

- [ ] One flat object; lowerCamelCase keys; every field described; unknown
      keys refused; published defaults equal the parser's.
- [ ] Every setting is marked `runtime`, and `fingerprint_version` stays 1.
- [ ] `config.rs` holds `definition()` and `<Name>SecretStoreConfig`, whose
      one `parse` both `validate` and `create` call; `validate` is pure and
      refuses with a `ConfigurationRefusal` naming the setting.
- [ ] A backend credential is a top-level `Field::secret()` field; the
      configuration needs no secret reference.
- [ ] Any use of the scope is in `create`, not `validate`.

Behaviour

- [ ] `create` does no I/O; `open` does the readiness I/O within the
      deadline; `close` releases what `open` acquired.
- [ ] `get_secret` resolves exactly the given name, fails `notFound` for a
      missing one, returns the stored text unchanged with
      `SecretValue::new` and is cancel-safe.
- [ ] Each backend call is bounded well inside the 30-second deadline.
- [ ] The secret store serves only the secrets its configuration names.
- [ ] Every failure is a `ProviderError` with the right reason; only a
      failure that can pass on its own is `unavailable`.
- [ ] No value, secret setting or backend content appears in a message, log
      record, metric or `Debug` output; parse failures are reported by
      position.
- [ ] No value, or cache of values, is written to a file or other store.
- [ ] Any log record goes through `log` and names the resource.

Tests and documentation

- [ ] `secret_store_conformance` passes with present and missing names.
- [ ] `open` failures are tested for their reasons and value-free messages.
- [ ] A store that reads at every request is tested for a changed value at
      the next request and for request failures with their reasons.
- [ ] Each `validate` refusal, the schema refusals, each change class and
      the kind's lists are tested.
- [ ] A `Field::secret()` setting's value is tested to stay out of every
      message.
- [ ] `README.md` says what is read, when, what is cached and when a change
      takes effect.
- [ ] `CONFIGURATION.md` lists every field, the failure reasons and an
      example entry.
