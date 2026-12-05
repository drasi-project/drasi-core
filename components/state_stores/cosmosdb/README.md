# drasi-state-store-cosmosdb

Azure Cosmos DB (NoSQL API) durable `StateStoreProvider` for Drasi plugins and durable reactions (`is_durable() == true`).

## Layout

Each `store_id` maps to a logical partition (`/pk = {prefix}{store_id}`). By default, provision a dedicated container (e.g. `state`, partition key `/pk`). To share one Cosmos DB container with `drasi-index-cosmosdb` and `drasi-wal-cosmosdb`, configure `.with_partition_key_prefix("state:")`.

Documents use deterministic SpookyHash-128 IDs (`kv:{hash128(key)}`) with base64-encoded binary values (`/value/?` excluded from indexing via `default_indexing_policy()`). `set_many`, `delete_many`, and `clear_store` execute via single-partition `TransactionalBatch` (automatically chunked when exceeding 100 ops or ~1.8 MB).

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
