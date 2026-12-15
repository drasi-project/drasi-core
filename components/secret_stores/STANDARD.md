# Secret store standard

This guide states what a secret store (a `SecretStoreFactory` and the
`SecretStore` it creates) must do beyond compiling against the plugin SDK. It
applies to every crate in this directory. `drasi-secret-store-file` is the
reference implementation. The developer guide teaches writing one in
[Write services and providers](../../lib/docs/developer-guide/README.md#write-a-secret-store).

A secret store is a resource, not a graph component. The host constructs it
for a `secretStore` resource, opens it once, sends it requests and closes it
once. It has no lifecycle hooks, ports or host services, and it resolves the
`${secret:…}` and `${secret-json:…}` references of the components bound to
its resource.

## Declaration

- The factory returns
  `ProviderFactoryMetadata::new(implementation, ResourceRole::SecretStore, configuration_version, &schema)`.
  The kind is written `<publisher>.secret-store/<name>`, for example
  `drasi.secret-store/file`. The SDK refuses a kind whose role segment is not
  `secret-store`.
- The kind's lists provide `secrets` and nothing else:
  `KindCapabilities::new().with_provides(Claim::component(Capability::Secrets))`.
- `max_concurrency` (1 to 64, 16 by default) is the number of requests the
  secret store serves at once; the host refuses more as busy. Lower it when
  the backend cannot take 16.
- A changed `secretStores` entry always builds the secret store again, and
  the components that use it keep their state. A secret store keeps no data of
  its own, so mark its settings `runtime` (`Field::change`), which says the
  same in the published schema. The SDK computes the fingerprints from the
  marks (`ProviderFactoryMetadata::fingerprints`); no host reads a resource's
  fingerprints, so the crate's own tests are what holds them. Raise
  `with_fingerprint_version` when the meaning of the fingerprints changes.

## Configuration

- One flat object; keys are lowerCamelCase at every level, every field is
  described, every configuration type rejects unknown fields, and each
  published default equals the parser's default.
- A secret store's own configuration may use only environment references
  (`${env:…}`, `${env-json:…}`), never a secret: a secret store never depends
  on a secret store. Mark a credential the secret store needs for its backend
  with `Field::secret()`; a definition then accepts only an environment
  reference without a default there.
- `validate` is pure. It refuses a configuration the schema cannot refuse
  with a `ConfigurationRefusal` naming the setting.

## Lifecycle

- `create` builds the secret store from its configuration alone: no I/O, no
  clock, no connection.
- `open` runs once, before any request, and does the secret store's readiness
  I/O.
  A failure fails the resource's construction; classify it as
  `unavailable` when it can pass, otherwise `invalid` or `denied`.
- `get_secret` resolves one name. Calls run concurrently up to the declared
  concurrency, and the host bounds each by its 30-second deadline.
- `close` runs once, when the resource is retired; no request follows.
- A panic damages the secret store: every later request fails.
- The host caches nothing; each reference is resolved by one request when a
  component is built. State whether the secret store reads its backend at
  every request, so a changed value is used at the next resolution, or once
  at `open`, so a rotation needs a new secret store (a changed entry
  recreates the resource).

## Values and errors

- Return values with `SecretValue::new` (at most 64 KiB). `SecretValue` has
  no `Display` and its `Debug` is redacted; never log, print or format a
  value. Secret names are 1 to 1024 bytes without control characters. There
  is no listing call.
- Fail with a `ProviderError` whose reason is `notFound` (no such secret),
  `denied` (the backend refused access), `invalid` (a malformed request or
  backend content) or `unavailable` (the backend cannot be reached). Only
  `unavailable` is retried.
- A message never contains secret material: not a value, not the content of
  a file or response. Report a parse failure by position, as the file secret
  store does. The host logs the messages of `open`, a request and `close`
  only at debug level, on target `drasi::providers`, and its own errors name
  the secret store's kind, the secret and the reason, never a value. It
  returns the messages of `validate` and `create` to the caller as written,
  so those must never quote a configuration value.

## Packaging

- Publish the factory with
  `PluginDefinition::new_with_providers(id, version, vec![ProviderFactory::SecretStore(…)])`,
  or with `with_providers` beside component factories. Export it with
  `export_plugin!` behind the crate's `dynamic-plugin` feature: a secret store
  loads statically (`PluginLibrary::from_definition`) or as a library, through
  the `providers` extension.
- Name the package `drasi-secret-store-<name>`.

## Tests

Each secret store crate covers:

- `drasi_plugin_sdk::testing::secret_store_conformance(definition, kind, configuration, cases)`
  with present and missing names: it drives the secret store through the
  exported `providers` extension, checking open, the listed secrets, bounds,
  redaction, the declared concurrency and close;
- `open` failures (an unreachable or malformed backend) and that their
  messages carry no content (`testing::ProviderUnderTest`);
- the change class of each setting (`ProviderFactoryMetadata::fingerprints`
  and `change_from`);
- `validate` refusals, each naming its setting;
- the kind's lists: `secrets` provided, valid at the kind's sites.

## Documentation

`README.md` says what the secret store reads and when; `CONFIGURATION.md` lists
every field with its default and an example `secretStores` entry.
