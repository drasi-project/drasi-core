# drasi-reaction-common

This library holds the route template configuration the templating reactions
share: `TemplateSpec<E>` (one operation's template beside the reaction's
extension fields `E`), `RouteTemplates<E>` (`added`, `updated` and `deleted`
templates of one route) and `OperationType`. It owns no graph, query
evaluator, plugin registry, processing worker or output queue, and renders
nothing: templates are compiled and rendered by
[`drasi-template-common`](../template-common/README.md), and reactions choose
a route with `drasi_template_common::routing::select`. Each reaction declares
its own extension (the SSE reaction's is `drasi_reaction_sse::SseRoute`).

Both are strict: a `TemplateSpec` accepts `template` and its extension's own
fields, and `RouteTemplates` accepts `added`, `updated` and `deleted`; any
other key is refused. Extensions declare `deny_unknown_fields`. Because a
flattened extension never sees keys it does not declare, `TemplateSpec` reads
through a private form that refuses the keys left over after the extension.

Run `cargo test -p drasi-reaction-common` from the workspace.
