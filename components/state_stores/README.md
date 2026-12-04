# State Store Plugins

`StateStoreProvider` (`drasi_lib::state_store`) persists per-component state partitioned by `store_id` (`MemoryStateStoreProvider` by default; `drasi-state-store-redb` for persistent ACID storage).

Components receive the configured `Arc<dyn StateStoreProvider>` through `SourceRuntimeContext` / `ReactionRuntimeContext` in `initialize(context)` (accessible via `self.base.state_store()`). Partition keys under the component's own `id` so `deprovision()` / `clear_store()` stays isolated.
