# Legacy reference material

Code kept for reference only. Nothing here is a workspace member (the
workspace excludes `components/legacy`), nothing is built or tested by CI, and
nothing here is maintained. No code outside this folder may depend on it. The
crates keep their manifests as they were, with `workspace = true` and relative
path dependencies, so they do not build here. Git history has every file.

The legacy plugin model these crates implement (the descriptor plugin ABI 0.19,
the legacy `drasi-plugin-sdk` and `drasi-ffi-primitives`) has been removed from
the code base. Drasi now has one plugin model
([plugin architecture](../plugin-architecture.md)): the plugin ABI
(`components/plugin-abi`), the plugin SDK (`components/plugin-sdk`) and the
plugins in the type folders under `components/`, which reuse the legacy package
names with a new version. The [migration note](../../lib/docs/plugin-model-migration.md)
maps old names to new ones. When a family here is ported, write the plugin in
its type folder and delete the copy here.

| Folder | Contents |
|---|---|
| `sources/` | Legacy source plugins, their developer guide (`README.md`) and documentation standards |
| `reactions/` | Legacy reaction plugins, the reaction developer guide and their shared test support |
| `bootstrappers/` | Legacy bootstrap provider plugins and their guide |
| `identity/` | Legacy identity provider plugins (AWS, Azure, test fixture) |
| `secret_stores/` | Legacy secret store plugins (Azure Key Vault, file, keyring) |
| `state_stores/` | The redb state store |
| `wals/` | The redb write-ahead log |
| `plugin-sdk/` | The legacy plugin SDK (`drasi-plugin-sdk`) |
| `ffi-primitives/` | The legacy FFI primitives (`drasi-ffi-primitives`) |
| `common/` | `oracle-common`, `neo4j-common` and `kubernetes-common`, used only by legacy plugins |
| `examples/` | Legacy-only DrasiLib examples, see below |

## examples

Standalone DrasiLib examples whose purpose is a legacy-only component family
with no plugin port yet. They used the legacy `with_source`/`with_reaction`
APIs and legacy source, reaction and bootstrap crates. They were moved from
`examples/lib/` and their path dependencies point at the legacy crates in this
folder; they do not build against the current DrasiLib API.

| Example | Legacy component it demonstrates |
|---|---|
| `a2a-helloworld` | A2A reaction (and the redb state store) |
| `application-identity-provider` | In-process `ApplicationIdentityProvider` for legacy sources and reactions |
| `cloudflare-radar-dashboard` | Cloudflare Radar source and bootstrap provider |
| `dashboard` | Dashboard reaction |
| `gtfs-rt-getting-started` | GTFS-RT source and bootstrap provider |
| `here-traffic-getting-started` | HERE Traffic source and bootstrap provider |
| `hyperliquid-dashboard` | Hyperliquid source |
| `hyperliquid-market-data` | Hyperliquid source |
| `kubernetes-getting-started` | Kubernetes source and bootstrap provider |
| `loki` | Loki reaction |
| `neo4j-getting-started` | Neo4j source and bootstrap provider |
| `open511-getting-started` | Open511 source and bootstrap provider |
| `oracle-getting-started` | Oracle source and bootstrap provider |
| `ris-live-getting-started` | RIS Live source |
| `sui-deepbook-getting-started` | Sui DeepBook source |

When one of these families is ported, write its example against the plugin
under `examples/lib/` and delete the copy here.
