# drasi-wal-cosmosdb

Azure Cosmos DB (NoSQL API) `WalProvider` for Drasi transient push sources (HTTP, gRPC, WebSocket, etc.), enabling zero-local-disk crash recovery.

## Layout

Each registered `source_id` maps to a logical partition (`/pk = {prefix}{source_id}`):

- `wal:meta` (`docType = "wal_meta"`): monotonic sequence counter
- `ev:{seq:020}` (`docType = "wal_event"`): versioned serialized `SourceChange` ordered by `seqKey`

Per-source async write serialization ensures capacity enforcement (`RejectIncoming` / `OverwriteOldest`), oldest-entry eviction, event insertion, and counter updates commit atomically in a single `TransactionalBatch`.

By default, provision a dedicated container (e.g. `wal`, partition key `/pk`) with `default_indexing_policy()`. To share one Cosmos DB container across indexes, state store, and WAL, configure `.with_partition_key_prefix("wal:")`.

> **Latency & limit notes**: Unlike embedded `drasi-wal-redb`, each WAL append performs a Cosmos DB network round-trip. Each source partition is bounded by Cosmos DB's 20 GB logical partition limit and 2 MB item size limit.

## Usage

```rust,ignore
use std::sync::Arc;
use azure_identity::ManagedIdentityCredential;
use drasi_lib::DrasiLib;
use drasi_wal_cosmosdb::CosmosDbWalProvider;

let credential = ManagedIdentityCredential::new(None)?;
let wal = CosmosDbWalProvider::with_credential(
    "https://<account>.documents.azure.com:443/",
    credential,
    "drasi",
    "wal",
)
.with_region("East US");

let drasi = DrasiLib::builder()
    .with_wal_provider(Arc::new(wal))
    .build()
    .await?;
```

## Local Testing

```bash
cargo test -p drasi-wal-cosmosdb --lib
cargo test -p drasi-wal-cosmosdb -- --ignored --test-threads=1
```
