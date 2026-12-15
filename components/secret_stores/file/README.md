# File secret store

`drasi-secret-store-file` publishes the secret-store provider
`drasi.secret-store/file` (implementation `"1"`, configuration version `1`). It
loads statically (`PluginLibrary::from_definition(plugin()?)`) or dynamically
(build with `--features dynamic-plugin`).

Its one field, `path`, names a JSON file whose top-level object maps secret
names to string values. Every field, its failures and an example definition
are in [CONFIGURATION.md](CONFIGURATION.md). Every store provides `secrets`.
