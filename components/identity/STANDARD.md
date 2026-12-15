# Identity provider standard

This guide states what an identity provider (an `IdentityProviderFactory` and
the `IdentityProvider` it creates) must do beyond compiling against the plugin
SDK. It applies to every crate in this directory. `drasi-identity-test-fixture`
is the reference for the interface; it is a hermetic test identity provider and
is not published. As a test double it serves every destination and has no
`open` that can fail, so it does not show those two rules. The developer guide
teaches writing one in
[Write services and providers](../../lib/docs/developer-guide/README.md#write-an-identity-provider).

An identity provider is a resource, not a graph component. The host constructs
it for an `identityProvider` resource, opens it once, sends it credential
requests and closes it once. Components receive its credentials at activation
(`HostServices::activation_credentials`) or on request
(`HostServices::credentials`); no identity provider object crosses the plugin
boundary.

## Declaration

- The factory returns
  `ProviderFactoryMetadata::new(implementation, ResourceRole::IdentityProvider, configuration_version, &schema)`.
  The kind is written `<publisher>.identity-provider/<name>`, for example
  `drasi.identity-provider/test`. The SDK refuses a kind whose role segment is
  not `identity-provider`.
- The kind's lists provide `identity` and nothing else:
  `KindCapabilities::new().with_provides(Claim::component(Capability::Identity))`.
- `max_concurrency` (1 to 64, 16 by default) is the number of requests the
  identity provider serves at once; the host refuses more as busy.
- A changed `identityProviders` entry always recreates the resource, and its
  users keep their state. Mark settings `runtime` (`Field::change`), which
  says the same in the published schema. The SDK computes the fingerprints
  from the marks (`ProviderFactoryMetadata::fingerprints`); no host reads a
  resource's fingerprints, so the crate's own tests are what holds them.

## Configuration

- One flat object; keys are lowerCamelCase, every field is described, unknown
  fields are refused, and each published default equals the parser's default.
- Credentials the identity provider holds (a client secret, a token, a key)
  are top-level fields marked `Field::secret()`. A definition then accepts
  only a secret or environment reference there, resolved once, when the
  identity provider is constructed.
- `validate` is pure and refuses with a `ConfigurationRefusal` naming the
  setting.

## Requests

- A `CredentialRequest` carries at most 32 properties. Keys are 1 to 128 bytes
  of letters, digits, `.`, `_` and `-`; values are at most 4096 bytes without
  control characters. The Host sends `hostname` and `port` with a start-time
  request. The SDK names `port`, `scope`, `resource` and `username`
  (`drasi_plugin_sdk::credential_property`); other keys pass through.
- The `identityProviders` entry's fixed `context` overrides the properties a
  component supplies, so an operator can pin the audience or scope.
- Check the destination before returning a credential: answer a request for
  a host, scope or resource the identity provider does not serve with
  `denied`.

## Credentials

- Return `Credentials::UsernamePassword`, `Credentials::Token` (with its expiry
  in Unix milliseconds when the identity provider knows it) or
  `Credentials::Certificate` (both the certificate and the key, in PEM). Each
  field is at most 64 KiB; `Credentials::validate` checks the bounds.
- `Debug` never shows a credential; never log, print or format one.
- The host caches nothing: every request reaches the identity provider. An
  identity provider that issues expiring tokens owns their cache, their
  renewal and their expiry.

## Lifecycle and errors

- `create` builds the identity provider from its configuration alone; `open`
  does its readiness I/O once, before any request; `close` runs once, last.
- Each request is bounded by the host's 30-second deadline. A panic damages
  the identity provider: every later request fails.
- Fail with a `ProviderError` whose reason is `notFound` (no credentials for
  that request), `denied` (refused), `invalid` (a malformed request) or
  `unavailable` (the issuer cannot be reached); only `unavailable` is retried.
  A message never contains credential material.

## Packaging

- Publish the factory with `PluginDefinition::new_with_providers` or
  `with_providers`, and export it with `export_plugin!` behind the
  `dynamic-plugin` feature; an identity provider loads statically or as a
  library, through the `providers` extension.
- Name the package `drasi-identity-provider-<name>`: the role is written as a
  kind writes it. `drasi-identity-test-fixture` keeps its earlier name until
  it is renamed.

## Tests

Each identity provider crate covers:

- `drasi_plugin_sdk::testing::identity_conformance(definition, kind, configuration, request)`:
  bounded and redacted credentials, refused oversized requests, and close
  ending every later request;
- each form of credential it returns, and refusals for a destination it does
  not serve (`testing::ProviderUnderTest::credentials`);
- `open` failures and value-free messages;
- the change class of each setting and the kind's lists.

Component-side behaviour (start-time credentials, the on-demand service and
its limits) is covered by the Host SDK's tests, using the test fixture.

## Documentation

`README.md` says which issuer the identity provider talks to and what it
caches;
`CONFIGURATION.md` lists every field with its default and an example
`identityProviders` entry.
