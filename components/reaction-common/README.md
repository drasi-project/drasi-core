# Shared reaction behavior

This library contains the existing reaction template/configuration types and
protocol rendering reused by the reaction plugins. It owns no graph,
query evaluator, plugin registry, processing worker or output queue.

`TemplateSpec`, `QueryConfig`, `TemplateRouting` and `AdaptiveBatchConfig` were
extracted from the removed `drasi-lib::reactions::common` module. The optional `sse`
feature provides the SSE reaction's template configuration types; the sink
renders through `drasi-template-common`.

Run `cargo test -p drasi-reaction-common --features sse` from the workspace.
