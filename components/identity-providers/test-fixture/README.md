# Test identity provider

`drasi-identity-provider-test-fixture` publishes the hermetic identity
provider `drasi.identity-provider/test` (implementation `"1"`, configuration version
`1`) for tests of identity binding, activation credentials and on-demand
credentials. It loads statically (`PluginLibrary::from_definition(plugin()?)`)
or dynamically (build with `--features dynamic-plugin`). It is not published.

Every field, default and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md). Every provider provides `identity`.

The exported `drasi_test_identity_get_credentials_calls` and
`drasi_test_identity_reset` functions count requests across all providers of
the library.
