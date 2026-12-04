# Bootstrap Provider Contract

`BootstrapProvider::bootstrap(request, context, event_tx, settings)` delivers initial snapshot `BootstrapEvent`s before live streaming begins (`drasi_lib::bootstrap`).

- Filter emitted nodes and relations to labels requested in `request.node_labels` / `request.relation_labels`.
- Share element-ID construction and property mapping with the paired source via `drasi-<system>-common` so live updates reconcile against bootstrapped elements.
- Assign monotonic sequences via `context.next_sequence()` and return `BootstrapResult { event_count, source_position }` only when `source_position` represents a real replay boundary in the paired source's stream.
