# drasi-state-store-cosmosdb

Azure Cosmos DB (NoSQL API) durable `StateStoreProvider` for Drasi plugins and durable reactions (`is_durable() == true`).

## Layout

Each `store_id` maps to a logical partition (`/pk = {prefix}{store_id}`). By default, provision a dedicated container (e.g. `state`, partition key `/pk`). To share one Cosmos DB container with `drasi-index-cosmosdb` and `drasi-wal-cosmosdb`, configure `.with_partition_key_prefix("state:")`.

Small entries (`<= 32 KiB`) are deterministically packed into 64 hash buckets (`bkt:00`..`bkt:63`, `docType = "kv_bucket"`, up to `256 KiB` per bucket) while larger values or overflow keys spill transparently into dedicated `kv:{hash128(key)}` (`docType = "kv"`) documents (`/entries/?` and `/value/?` excluded from indexing via `default_indexing_policy()`). `set_many`, `delete_many`, and `clear_store` collapse into `<= 64` bucket operations (a single `TransactionalBatch` when within 100 ops / ~1.8 MB), and a per-store write-through cache (default `16,384` keys; disableable via `.with_cache_size(None)`) serves reads from memory for single-writer workloads.

## Usage

```rust,ignore
use std::sync::Arc;
use azure_identity::ManagedIdentityCredential;
use drasi_lib::DrasiLib;
use drasi_state_store_cosmosdb::CosmosDbStateStoreProvider;

let credential = ManagedIdentityCredential::new(None)?;
let state_store = CosmosDbStateStoreProvider::with_credential(
    "https://<account>.documents.azure.com:443/",
    credential,
    "drasi",
    "state",
)
.with_region("East US");

let drasi = DrasiLib::builder()
    .with_state_store_provider(Arc::new(state_store))
    .build()
    .await?;
```

## Local Testing

```bash
cargo test -p drasi-state-store-cosmosdb --lib
cargo test -p drasi-state-store-cosmosdb -- --ignored --test-threads=1
```
