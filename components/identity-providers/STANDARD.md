# Identity provider standard

This is the guide to writing an identity provider: an
`IdentityProviderFactory` and the `IdentityProvider` it creates. It applies to
every crate in this directory. The developer guide teaches the same ground
step by step in
[Write an identity provider](../../lib/docs/developer-guide/README.md#write-an-identity-provider).

Two providers live in this directory. The GitHub App provider
(`drasi-identity-provider-github-app`,
[github-app/src/provider.rs](github-app/src/provider.rs)) issues GitHub App
installation tokens, caches each until shortly before it expires, and checks
the App and its installation in `open`. The hermetic test fixture
(`drasi-identity-provider-test-fixture`,
[test-fixture/src/lib.rs](test-fixture/src/lib.rs)) returns fixed
credentials and talks to no issuer. The developer guide's Stockroom example
(`stockroom.identity-provider/warehouse-identity`,
[identity.rs](../../lib/docs/developer-guide/stockroom/src/extensions/identity.rs))
adds a secret setting and a destination check. Where a rule below concerns an
issuer, a cache or an `open`, only the GitHub App provider shows it. The
components that use credentials (the PostgreSQL, MySQL and SQL Server
sources and the stored-procedure reactions) show the other side of each
exchange.

## What an identity provider does

An identity provider is a resource, not a graph component. A definition
declares one under `identityProviders`; a component names it with `identity`,
or every component that takes credentials does through `defaults.identity`.
The Host builds one provider for the entry, opens it once, sends it
credential requests and closes it once. Every component bound to the entry
shares that provider. No provider object crosses to a component: components
receive only `Credentials`, by one of two paths.

- **Pushed at activation.** A component factory that declares
  `HostServices::activation_credentials` names its endpoint through
  `ActivationCredentialEndpoint`. Before each Start, and before an erasing
  Dispose, the Host asks the provider for credentials for that endpoint and
  passes them in `StartContext` or `DisposeContext`.
- **On demand.** A component factory that declares `HostServices::credentials`
  receives a `CredentialService` in `ServiceBindings::credentials` and asks for
  credentials with its own properties (for example an OAuth `scope`) while it
  is activated. This is how a long-running component renews an expiring
  token.

Both paths reach the provider through the same request
(`IdentityResource::request`, `components/host-sdk/src/plugins/services/identity.rs`):
the Host adds the entry's fixed `context` to the properties, encodes the
request, calls `IdentityProvider::get_credentials` and checks the reply. The
Host caches nothing, so every Start, every erasing Dispose and every
on-demand request reaches the provider.

## Types and traits

Every item is in `drasi_plugin_sdk` unless the path says otherwise.

| Item | What it is for |
|---|---|
| `IdentityProviderFactory` | The factory. Required: `metadata` (constant; read once, when the plugin definition is built) and `create`. Optional: `validate`, which passes everything by default. |
| `IdentityProvider` | The provider. Required: `get_credentials`. Optional: `open` and `close`, which do nothing by default. |
| `ProviderFactoryMetadata` | The published declaration: `new(implementation, role, configuration_version, &schema)`, `with_kind_capabilities`, `with_fingerprint_version`, `with_max_concurrency`, and `fingerprints` for tests. |
| `ResourceRole::IdentityProvider` | The role every identity provider factory declares. |
| `implementation(kind)` | The `ImplementationIdentity` of a kind at implementation version `1`. |
| `ProviderCreateRequest` | One construction: `implementation`, `configuration_version`, the resolved `configuration` (its `Debug` redacts it) and `scope`. |
| `ProviderScope` | Where the provider is built: `instance`, `graph` (for a graph-owned resource) and `resource`. |
| `CredentialRequest` | The bounded properties of one request: `get`, `with`, `validate`; its `Debug` shows keys only. |
| `credential_property` | The documented keys: `PORT`, `SCOPE`, `RESOURCE`, `USERNAME`. The Host also sends `hostname` at activation; there is no constant for it. |
| `Credentials` | The answer: `UsernamePassword`, `Token` (with `expires_at_ms`) or `Certificate`; `kind`, `validate`, `try_into_auth_pair`; its `Debug` shows no credential. |
| `ProviderError`, `ProviderErrorReason` | A failed request or `open`: `not_found`, `denied`, `invalid`, `unavailable` (or `new(reason, message)`); only `unavailable` is retryable. |
| `ProviderFactory::IdentityProvider` | Wraps the factory for the plugin definition. |
| `PluginDefinition::new_with_providers`, `PluginDefinition::with_providers` | Build the plugin definition; `with_providers` replaces the provider list, so pass every provider factory in one call. |
| `export_plugin!` | Exports the definition from the `cdylib`, behind the `dynamic-plugin` feature. |
| `config::{Schema, Field, ValueType}` | The configuration schema; `Field::change`, `Field::secret`, `Field::default`, `Field::allowed`. |
| `contracts::{KindCapabilities, Claim, Capability::Identity, ChangeClass, ConfigurationRefusal}` | Kind lists, change marks and named refusals. |
| `testing::identity_conformance`, `testing::ProviderUnderTest` | The conformance kit and a provider driven through the exported ABI (feature `test-support`). |

A provider author does not implement the component side, but should know it:
`HostServices::{activation_credentials, credentials}`,
`ActivationCredentialEndpoint` and `ActivationCredentialContext` (the
endpoint, read purely from configuration), `StartContext::credentials` and
`take_credentials`, `DisposeContext::credentials`, `CredentialService::request`,
`CredentialError` and `CredentialErrorKind`, and `UnsupportedCredentials` (a
component refusing a credential form it cannot use).

## Lifecycle

An identity provider has no component lifecycle hooks, ports or Host
services. Its life is the resource's.

| Step | What the Host does | What the provider must do |
|---|---|---|
| Definition | `plugin()` builds the `PluginDefinition`; the SDK validates `metadata()` | Return constant metadata (see Declaration). |
| Check | The Host checks the entry against the schema. When every value is a literal, it also calls `validate` with a placeholder `ProviderScope` | `validate` is pure: no I/O, no clock, no dependence on `scope`. |
| Construct | The Host resolves secret and environment references, then calls `validate` and `create` | `create` builds the provider from its configuration alone: no I/O, no connection, no worker. |
| Open | One `open`, before any request (the SDK refuses a request until `open` succeeds), bounded by the 30-second deadline. A failure closes the provider and fails the resource | Do the readiness I/O once: reach the issuer, load a key, fetch metadata. The GitHub App provider's `open` checks the App and its installation (`GitHubAppIdentityProvider::open`); the test fixture has none. |
| Requests | `get_credentials` calls, concurrently up to `max_concurrency`, each bounded by the deadline | Answer each request independently (see Requests and Credentials). |
| Change | Every change to the entry, whatever the mark of the changed setting, recreates the resource: a new provider is built and opened, and the components that use it are recreated with their data kept ([Changes to the entry](#changes-to-the-entry)) | Nothing: a changed setting reaches a new provider. |
| Close | The Host waits for in-flight requests, then calls `close` once; no request follows | Release what `open` acquired. Drop any cache. |

How requests line up with a component's lifecycle:

- **Start.** A component whose factory declares `activation_credentials`
  receives credentials at every Start, resolved anew. Pause and Resume carry
  none; the component keeps the credentials of its current activation.
- **Stop.** The on-demand window closes when Stop completes; later
  `CredentialService::request` calls fail `Closed`.
- **Erasing Dispose.** The component receives credentials resolved anew,
  because erasure may reach the external system without a Start in this
  process; the on-demand window is open for the Dispose. A retried Dispose
  that polls an accepted operation resolves nothing.
- **Failure.** A provider failure at Start fails the Start (see Errors).

The provider cannot tell a Start's request from an erasing Dispose's, and
must not need to.

## Declaration

- The factory's `metadata` returns
  `ProviderFactoryMetadata::new(implementation(KIND), ResourceRole::IdentityProvider, CONFIGURATION_VERSION, &schema)`
  (`TestIdentityProviderFactory::metadata`, `test-fixture/src/lib.rs`). The SDK
  refuses it unless the configuration version is above zero, the schema is
  valid, every key is lowerCamelCase and every field is described.
- The kind is written `<publisher>.identity-provider/<name>`
  (`drasi.identity-provider/test`). The SDK refuses a kind whose role segment
  is not `identity-provider`.
- The kind's lists provide `identity` and nothing else:
  `KindCapabilities::identity_provider()`, which `ProviderFactoryMetadata::new`
  declares for the role, so the factory sets no lists of its own
  (`TestIdentityProviderFactory::metadata`); the SDK refuses lists whose
  `provides` differ when the plugin is defined.
  A provider has no slots and requires nothing. The Host gives a provider
  exactly the claims its kind provides (`provider_claims`,
  `components/host-sdk/src/management/providers.rs`).
- `max_concurrency` (1 to 64, 16 by default) is the number of requests one
  provider serves at once. The Host and the SDK both refuse a request beyond
  it as busy, at once, without queueing. Lower it when the issuer cannot take
  16 concurrent calls, with `ProviderFactoryMetadata::with_max_concurrency`.
  No plugin in this repository lowers it.
- Mark every setting `runtime` (`Field::change(ChangeClass::Runtime)`): the
  provider keeps no data, and a changed entry builds it again while its
  users keep their state. Never mark a setting `state` or `live`. The
  fingerprints come from the marks (`ProviderFactoryMetadata::fingerprints`);
  raise `with_fingerprint_version` only when their meaning changes.

## Changes to the entry

DrasiLib plans a changed `identityProviders` entry as it plans a changed
component, from the change of the entry's fingerprints
(`HostManagementResources::plan_update` and `provider_change`,
`components/host-sdk/src/management.rs`; `resource_update_plan`,
`lib/src/graph/engine/update_plan.rs`). The fingerprints are computed with
`ProviderFactoryMetadata::fingerprints` over the stored entry: a reference
counts as its written text and a `Field::secret()` value as a placeholder,
so a changed value behind an unchanged reference is not a change of the
entry.

An identity provider keeps no data, so the mark of a setting does not change
the plan; every change rebuilds it:

| What changed | Fingerprint change | Plan |
|---|---|---|
| A `runtime` setting | runtime | Recreate, users keep their data |
| A `state` setting, or an unmarked one (unmarked counts as `state`) | state | Recreate, users keep their data |
| A `live` setting, which enters no fingerprint | none | Recreate, users keep their data |
| Only the entry's fixed `context` | runtime | Recreate, users keep their data |
| Another kind, implementation version or configuration version, another named host instance, or a switch between a factory entry and a host instance | state | Recreate, users keep their data |

So every change of the entry has one plan, Recreate with Preserve, and is
never refused for discarding data: an identity provider holds none. What
happens:

1. The Host closes the old identity provider and builds a new one from the
   new entry (`create`, then `open`).
2. DrasiLib recreates, with their data kept, every created component that
   uses it: each component bound to it through `identity` or
   `defaults.identity`. It also recreates the users of any resource that
   depends on it.
3. Each user's factory must accept Recreate with Preserve
   (`validate_update_plan`); a user that refuses it, a user with an
   unfinished accepted update, or a user not built by a factory refuses the
   whole change (`lib/src/management/runtime/update_planning.rs`).
4. Each recreated user asks the new provider for credentials at its Start,
   and its on-demand `CredentialService`, if it declares one, reaches the
   new provider.

Because the plan does not depend on the mark, the mark only states what a
change means; mark every setting `runtime`, as [Declaration](#declaration)
says. The planning is tested in
`provider_recipes::a_changed_provider_entry_is_planned_from_its_fingerprints`
(`components/host-sdk/tests/provider_recipes.rs`), which covers state stores
and the file secret store; no test changes an identity provider entry.

## Configuration

- Keys are lowerCamelCase at every level, every field is described, and each
  published default equals the parser's default. The SDK refuses unknown keys
  and values outside a field's type or `allowed` list before `validate` or
  `create` runs.
- Mark every setting that holds credential material (a client secret, a
  refresh token, a private key) `Field::secret()`. A definition then accepts
  only `${secret:NAME}` or `${env:NAME}` there, with no fallback value; a
  literal or a parameter is refused. The Host resolves it once, when it constructs the
  provider, and it never enters a fingerprint. A secret field has no default.
  An identity provider may read a secret store; the Stockroom example's
  `token` is one (`WarehouseIdentityFactory::metadata`, `identity.rs`).
- `validate` parses what `create` parses and refuses what the schema cannot,
  with a `ConfigurationRefusal` naming the setting
  (`ConfigurationRefusal::at`). The refusal crosses the ABI with its
  setting, and DrasiLib refuses the definition at
  `identityProviders.<name>.config.<setting>`. Its message reaches the
  operator as written, so it never quotes a configuration value. The
  fixture's `TestIdentityProviderConfig::parse` (`test-fixture/src/config.rs`)
  is the one parser both use.
- A configuration value that only the issuer can check (a client ID the
  issuer does not know) is checked in `open`, not in `validate`.

## Requests

- A `CredentialRequest` has at most 32 properties. Keys are 1 to 128 bytes of
  letters, digits, `.`, `_` and `-`; values are at most 4096 bytes without
  control characters. The SDK refuses a request beyond these bounds as
  `invalid` before the provider sees it.
- A request at activation carries `hostname` and `port` (the port in decimal),
  from the component's `ActivationCredentialContext`. An on-demand request
  carries only what the component sends. The entry's fixed `context`
  overrides both, so an operator can pin an audience, tenant or scope. The
  provider sees only the merged properties.
- Check the destination before returning a credential. Answer a request for a
  host, scope or resource the provider does not serve with `denied`, and a
  request that lacks a property the provider needs with `invalid`. The
  Stockroom example denies any `hostname` but its warehouse
  (`WarehouseIdentity::get_credentials`, `identity.rs`). A provider that
  serves every destination, as the test fixture does, needs no check; say so
  in its README.
- Ignore properties the provider does not use.
- `get_credentials` is cancel-safe: when the deadline passes the Host
  cancels the request and the provider's future is dropped, and the provider
  must stay consistent (a cache entry is filled whole or not at all).
- One provider serves every component bound to its entry. Decide only from
  the request's properties and the provider's configuration, never from which
  component asked: it is not told.

## Credentials

- Return the form the issuer issues: `Credentials::UsernamePassword`,
  `Credentials::Token` or `Credentials::Certificate` (a PEM certificate and a
  PEM private key, both nonempty). Each field is at most 64 KiB. The SDK
  checks the reply with `Credentials::validate` and turns a reply beyond the
  bounds into an `invalid` failure. The fixture returns each form
  (`TestIdentityProvider::get_credentials`, `test-fixture/src/provider.rs`).
- Set `expires_at_ms` (Unix milliseconds) on a token whose expiry the
  provider knows. The Host does not read it; it tells the component when to
  ask again.
- A component may refuse a form it cannot use. The PostgreSQL and MySQL
  sources and stored-procedure reactions take a username with a password or
  token through `Credentials::try_into_auth_pair`, which refuses a
  certificate with `UnsupportedCredentials` (`PostgresSource::activate`,
  `components/sources/postgres/src/component.rs`). The SQL Server source
  uses a token as an access token and refuses a certificate
  (`provider_authentication`, `components/sources/mssql/src/credentials.rs`).
  Document which forms the provider returns.
- The provider owns caching, renewal and expiry. When it caches, key the cache
  by the merged request properties, keep it in memory only and drop it at
  `close`; never return a credential issued for one destination or scope to
  a request for another. Return a token with enough life left for the
  component to use it, and renew it before it expires. The GitHub App provider
  shares its client and caches through `drasi-github-common`
  ([caching](github-app/README.md#caching)).
- Activation credentials last for one activation. A component that needs a
  credential to outlive its token declares `HostServices::credentials` and
  asks again, as Stockroom's summary service does
  (`ReorderSummaryService::run`,
  `lib/docs/developer-guide/stockroom/src/extensions/summary.rs`). The SQL
  Server source renews its activation credentials this way before each
  later connection (`ActivationIdentity`,
  `components/sources/mssql/src/credentials.rs`).

## Errors

Fail a request, or `open`, with a `ProviderError`. `open` returns
`anyhow::Result`; return the `ProviderError` through it, so the Host keeps its
reason. Without one the Host cannot tell an unreachable issuer from a
permanent failure.

| Reason | Use it when | At Start or an erasing Dispose | On demand |
|---|---|---|---|
| `notFound` | The issuer has no credentials for this request | Permanent failure | `CredentialErrorKind::NotFound`, an authentication failure |
| `denied` | The provider or the issuer refuses the destination, scope or caller | Permanent failure | `Denied`, an authentication failure |
| `invalid` | The request is malformed, lacks a needed property, or the issuer's answer is unusable | Permanent failure | `Invalid`, an authentication failure |
| `unavailable` | The issuer cannot be reached or timed out; a retry may pass | Retryable failure | `Unavailable`, transient and retryable |

The Host adds its own failures: busy (beyond `max_concurrency`, or four
on-demand requests of one component in flight; retryable), the 30-second
deadline (`unavailable`), closed, and panicked. A panic damages the provider:
every later request fails as panicked, which is permanent. Bound each issuer
call well inside the deadline, so a slow issuer fails as `unavailable` with
the provider's own message. The GitHub App provider bounds each call to six
seconds and a token request to 25 seconds.

## What is never logged or stored

- Never log, print, format or put into an error message a credential, a
  secret setting's value or an issuer's response body. `Credentials` and
  `ProviderCreateRequest` redact themselves in `Debug`; do not format their
  fields yourself.
- A `ProviderError` message reaches the component (`CredentialError::message`)
  and the Host's debug log, and is cut to 4096 bytes. Name what failed (the
  issuer, the destination's property key, an HTTP status), never a value the
  issuer returned.
- Log a request's property keys, never its values, as the Host and
  `CredentialRequest`'s `Debug` do.
- Never write credentials to disk, to a state store or to another process.
  A component never persists them or copies them into its configuration
  (`StartContext::credentials`).

## Observability

- Log through the `log` facade (`drasi_plugin_sdk::log`). A provider runs
  outside any component's telemetry scope, so a record names the provider's
  kind and `ProviderScope::resource` in its text.
- The Host logs each failed `open`, request and `close` once, at debug, on
  target `drasi::providers`, with the provider's message. A failed Start
  reports only the reason; an on-demand failure gives the component the
  provider's message. Do not log the same failure again. Log at info what the provider decides itself (a renewed
  signing key) and at warn a degradation it continues through (a renewal
  that failed while the cached token is still valid). The test fixture logs
  nothing.

## Packaging

- Publish the factory with
  `PluginDefinition::new_with_providers(PLUGIN_ID, env!("CARGO_PKG_VERSION"), vec![ProviderFactory::IdentityProvider(…)])`,
  or with `with_providers` beside component factories, from a `plugin()`
  function (`plugin`, `test-fixture/src/lib.rs`).
- Export it with `export_plugin!(plugin())` behind the crate's
  `dynamic-plugin` feature (`test-fixture/src/lib.rs`). An identity
  provider loads statically (`PluginLibrary::from_definition`) or as a
  library, through the `providers` extension.
- Name the package `drasi-identity-provider-<name>`; such a package may
  provide identity-provider kinds only. Declare
  `[package.metadata.drasi-plugin]` with `abi-version` and `name` (the package
  name without `drasi-`), crate types `lib` and `cdylib`, and a
  `dynamic-plugin` feature (`test-fixture/Cargo.toml`). A test-only provider
  sets `publish = false`.
- Use `drasi-plugin-sdk` for Drasi interfaces. Shared protocol and
  authentication libraries are allowed, preserving
  [plugin dependency isolation](../PLUGINS.md#plugin-dependencies).
- Lay the crate out as the fixture does: `lib.rs` holds the kind constant
  (`<NAME>_KIND`, the kind's name in upper snake case: `TEST_KIND`) and other
  constants, `plugin()`, the export and the factory
  (`<Name>IdentityProviderFactory`); `config.rs` the schema `definition()` and
  the parsed `<Name>IdentityProviderConfig`; `provider.rs` the
  `<Name>IdentityProvider`; and `tests.rs` the unit tests. A provider with an
  issuer client or a cache adds a module for each, beside `provider.rs`.

## Tests

Each identity provider crate covers:

- `testing::identity_conformance(plugin()?, KIND, configuration, request)` for
  each credential form it returns: the provider opens, answers, returns
  bounded and redacted credentials, refuses an oversized request, fails a
  request beyond its declared `max_concurrency` busy, and fails every
  request after `close` as closed
  (`every_credential_kind_passes_identity_conformance`);
- each failure reason it returns, with its retryability, and a message free of
  credential material (`testing::ProviderUnderTest::credentials`;
  `configured_failures_keep_their_reason`);
- its destination checks, when it has them: a request for a destination it
  does not serve fails `denied`;
- `open` failures, when it implements `open`: an unreachable issuer fails
  `unavailable`, a refused one `denied`, and the message carries no value;
- `validate` refusals, each naming its setting without quoting the value
  (`unsupported_configurations_are_refused`), and published defaults equal to
  the parser's (`published_defaults_are_the_parsers`);
- the change class of each setting (`ProviderFactoryMetadata::fingerprints`
  and `change_from`; `every_setting_rebuilds_the_provider`);
- the kind's lists: `identity` provided, valid at the kind's sites
  (`every_provider_provides_identity`).

Run `cargo test --locked -p <package>` with and without
`--features dynamic-plugin`. Component-side behaviour (activation
credentials, the on-demand service and its limits) is covered by the Host
SDK's tests, using the test fixture.

## Documentation

- `README.md` says which issuer the provider talks to, which destinations it
  serves, which credential forms it returns and what it caches.
- `CONFIGURATION.md` lists every field with its type, default and whether it
  is secret, and gives an example `identityProviders` entry and the
  component's `identity` that names it.

## Checklist

- [ ] The factory implements `IdentityProviderFactory`; `metadata` is
      constant and uses `ResourceRole::IdentityProvider`, a kind
      `<publisher>.identity-provider/<name>` and a configuration version
      above zero.
- [ ] The kind's lists provide `identity` and nothing else.
- [ ] `max_concurrency` is the default 16 or set to what the issuer can take.
- [ ] Every setting is marked `runtime`; `with_fingerprint_version` is
      raised only when the fingerprints' meaning changes.
- [ ] Keys are lowerCamelCase, every field is described, and published
      defaults equal the parser's.
- [ ] Every setting holding credential material is `Field::secret()`.
- [ ] `validate` and `create` share one parser, do no I/O, do not depend on
      `scope`, and refuse with a `ConfigurationRefusal` naming the setting
      without quoting its value.
- [ ] `open` does the readiness I/O once, including checks only the issuer
      can make, and fails with a `ProviderError`; `close` releases what
      `open` acquired and drops any cache.
- [ ] `get_credentials` checks the destination (or the README says it serves
      every destination), answers `denied` or `invalid` as the rules say,
      ignores properties it does not use, and decides only from the request's
      properties and its configuration.
- [ ] It returns only bounded credentials of the forms the README names, with
      `expires_at_ms` on a token whose expiry it knows.
- [ ] Any cache is in memory, keyed by the merged request properties, and
      renewed before expiry.
- [ ] `get_credentials` is cancel-safe.
- [ ] Every failure is a `ProviderError` with the reason the table gives;
      only `unavailable` marks a failure a retry may fix; each issuer call is
      bounded within the 30-second deadline.
- [ ] No credential, secret value or issuer response is logged, formatted,
      put in an error message, or written anywhere; request properties are
      logged by key only.
- [ ] Logs go through `log`, name the provider, and do not repeat a failure
      the Host logs.
- [ ] `plugin()` uses `new_with_providers` or `with_providers`;
      `export_plugin!` is behind `dynamic-plugin`.
- [ ] The package is `drasi-identity-provider-<name>`, declares
      `[package.metadata.drasi-plugin]`, builds `lib` and `cdylib`, and
      uses `drasi-plugin-sdk` for Drasi interfaces; any shared helper
      preserves plugin dependency isolation.
- [ ] The files are `lib.rs`, `config.rs`, `provider.rs` and `tests.rs`, and
      the types are `<Name>IdentityProviderFactory`,
      `<Name>IdentityProviderConfig` and `<Name>IdentityProvider`.
- [ ] Tests cover `identity_conformance` (which also checks the declared
      `max_concurrency`) for each credential form, each failure reason,
      destination checks and `open` failures where they exist, `validate`
      refusals and defaults, change classes and
      the kind's lists, with and without `dynamic-plugin`.
- [ ] `README.md` and `CONFIGURATION.md` say what the Documentation section
      requires.
