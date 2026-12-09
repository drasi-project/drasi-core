# drasi-wal-cosmosdb

Azure Cosmos DB (NoSQL API) `WalProvider` for Drasi transient push sources (HTTP, gRPC, WebSocket, etc.), enabling zero-local-disk crash recovery.

## Layout

Each registered `source_id` maps to a logical partition (`/pk = {prefix}{source_id}`):

- `wal:meta` (`docType = "wal_meta"`): monotonic sequence counter
- `wb:{first_seq:020}` (`docType = "wal_batch"`): packed batch of one or more versioned serialized `SourceChange` entries ordered by `lastSeqKey`

Leader-follower group commit coalesces concurrent `append()` calls into a single packed `WalBatchDoc` + `wal:meta` `TransactionalBatch` (along with any `OverwriteOldest` evictions/trims) while every caller still awaits durable Cosmos DB commit before returning. `default_indexing_policy()` excludes `/entries/?` and `/data/?` and defines composite indexes on `(docType, lastSeqKey ASC/DESC)`.

By default, provision a dedicated container (e.g. `wal`, partition key `/pk`) with `default_indexing_policy()`. To share one Cosmos DB container across indexes, state store, and WAL, configure `.with_partition_key_prefix("wal:")`.

> **Latency & limit notes**: Unlike embedded `drasi-wal-redb`, each WAL append performs a Cosmos DB network round-trip. Each source partition is limited to 20 GB (the Cosmos DB logical partition limit), and each individual document (including a packed WAL batch) is limited to 2 MB.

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
