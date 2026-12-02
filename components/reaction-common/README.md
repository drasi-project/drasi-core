# Shared reaction behavior

This library contains the existing reaction template/configuration types and
protocol rendering reused by the reaction plugins. It owns no graph,
query evaluator, plugin registry, processing worker or output queue.

`TemplateSpec` and `RouteTemplates` were extracted from the removed
`drasi-lib::reactions::common` module. Reactions choose a template with
`drasi_template_common::routing::select`. The optional `sse`
feature provides the SSE reaction's template configuration types; the reaction
renders through `drasi-template-common`.

Both are strict: a `TemplateSpec` accepts `template` and its extension's own
fields, and `RouteTemplates` accepts `added`, `updated` and `deleted`; any
other key is refused. Extensions declare `deny_unknown_fields`. Because a
flattened extension never sees keys it does not declare, `TemplateSpec` reads
through a private form that refuses the keys left over after the extension.

Run `cargo test -p drasi-reaction-common --features sse` from the workspace.
