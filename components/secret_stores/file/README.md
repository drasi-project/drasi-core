# File secret store

`drasi-secret-store-file` publishes the secret store `drasi.secret-store/file`
(implementation `"1"`, configuration version `1`). It loads statically
(`PluginLibrary::from_definition(plugin()?)`) or dynamically (build with
`--features dynamic-plugin`).

Its one field, `path`, names a JSON file whose top-level object maps secret
names to string values. Values are read per request: the secret store reads
and parses the whole file when it opens, to check it, and again at every
request, and keeps no value between requests; it writes nothing. A value
changed in the file is therefore used the next time a component that
references it is built, with no rebuild of the secret store. Replace the file
atomically (write a new file and rename it over the old one), so that no
request reads a half-written file. A name that is not in the file fails
`notFound`.

Each read is bounded: a file over 4 MiB fails `invalid`, and a read that has
not finished after 10 seconds fails `unavailable`, inside the Host's
30-second request deadline. A request whose future is dropped leaves the
secret store unchanged.

Every field, its failures and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md). Every file secret store provides
`secrets`. The crate follows the
[secret store standard](../STANDARD.md).
