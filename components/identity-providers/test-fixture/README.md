# Test identity provider

`drasi-identity-provider-test-fixture` publishes the hermetic identity
provider `drasi.identity-provider/test` (implementation `"1"`, configuration
version `1`) for tests of identity binding, activation credentials and
on-demand credentials. It is a test fixture, not published, and the only
identity provider in this repository.

It talks to no issuer and caches nothing. Every request returns the
configured fixed credentials, for any destination, or the configured
failure, so it needs no `open` or `close`. With `echoProperties` the password
or token is the request's properties and the provider's call number, which
lets a test see the context a component sent and each refresh.

It loads statically (`PluginLibrary::from_definition(plugin()?)`) or
dynamically (build with `--features dynamic-plugin`). Every field, default
and an example definition are in [CONFIGURATION.md](CONFIGURATION.md). Every
provider provides `identity`.

`drasi_test_identity_get_credentials_calls()` counts the requests served by
every provider the statically linked crate created in the process; a test
compares two readings. A dynamically loaded copy of the library keeps its own
count, which is not exported.
