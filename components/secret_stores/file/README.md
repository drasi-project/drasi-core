# File secret store

`drasi-secret-store-file` publishes the secret store `drasi.secret-store/file`
(implementation `"1"`, configuration version `1`). It loads statically
(`PluginLibrary::from_definition(plugin()?)`) or dynamically (build with
`--features dynamic-plugin`).

Its one field, `path`, names a JSON file whose top-level object maps secret
names to string values. The secret store reads the whole file once, when it
opens, and serves every request from memory; it writes nothing. A changed file
is therefore used only after the secret store is built again: at the next
start of its graph, or when its `secretStores` entry changes. A name that is
not in the file fails `notFound`.

Every field, its failures and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md). Every file secret store provides
`secrets`. The crate follows the
[secret store standard](../STANDARD.md).
