# Legacy reference material

Code kept for reference only. Nothing here is a workspace member, nothing is
built or tested by CI, and nothing here is maintained.

## examples

Standalone DrasiLib examples whose purpose is a legacy-only component family
with no plugin port yet. They used the legacy `with_source`/`with_reaction`
APIs and legacy source, reaction and bootstrap crates. They were moved from
`examples/lib/` and their path dependencies were adjusted to this location;
they do not build against the current DrasiLib API.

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

When one of these families is ported to the plugin model, write its example
against the plugin under `examples/lib/` and delete the copy here.
