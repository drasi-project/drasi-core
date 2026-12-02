# Log reaction: design

`drasi.standard/log` writes each graph change it receives as one text line. This
document describes how it works. [CONFIGURATION.md](CONFIGURATION.md) lists
every setting, the template reference and the legacy mapping.

## Purpose and scope

The reaction is for development, demos and operational tracing. It accepts the
standard graph-change schema on its `in` port, so it works directly behind a
source, a transformer or a continuous query. For each change it either renders
a Handlebars template chosen by output and operation, or formats the change as
JSON or as the legacy compact form. It then sends the line to the host's
logger (through the `log` facade), stdout or stderr.

The reaction stores nothing. It has no checkpoint and no buffer; stdout and stderr
writes run on a shared writer thread per stream.

## Architecture

```
InputEnvelope ─► ReactionOutputs::output_for(stream) ─► alias
             └─► GraphChangeBatch::notifications ─► per change:
                     Renderer: alias + operation group ─► template | format
                 ─► lines ([id] header?, [id] message…)
                 ─► Emitter: log facade (host logger) | stdout/stderr writer thread (write_all + flush)
```

| Piece | Location | Responsibility |
|---|---|---|
| `LogReactionFactory` | `src/lib.rs` | Metadata, configuration details, factory update planning, construction |
| `LogReactionConfig` | `src/config.rs` | Fields, defaults, published schema (typed nested schemas for `routes` and `defaultTemplate`) |
| `Renderer` | `src/render.rs` | Template compilation and static validation, route resolution, `json` helper, plain formats |
| `Emitter` | `src/output.rs` | Writing lines to the selected output |
| `LogReaction` | `src/component.rs` | Lifecycle hooks, management (assess/apply), `handle` |

## Rendering

**Compile once.** Construction (and an in-place update) compiles every
non-empty template once with the shared template engine
(`drasi-template-common`). Nothing is parsed per change.

**Static validation.** Each compiled template is walked, including blocks,
`else` branches, sub-expressions and hash arguments:

- every helper call must name a supported helper: the Handlebars built-ins
  (`if`, `unless`, `each`, `with`, `lookup`, `raw`, `log`, `eq`, `ne`, `gt`,
  `gte`, `lt`, `lte`, `and`, `or`, `not`, `len`) plus `json`;
- partials (`{{> p}}`) and decorators (`{{*inline}}`) are rejected, because
  the reaction registers none.

A walk is used instead of a trial render because a trial render only visits the
branches that one sample context selects. The helper list is fixed in the
shared engine, so a Handlebars feature enabled elsewhere in the build (for
example `string_helpers`) never changes which templates are accepted. Strict
mode is enabled, as in every reaction: a missing value is a render failure
(the legacy reaction rendered an empty string), handled by
`renderFailurePolicy`. A template that serves operations with and without a
`before` image tests it with `{{#if before}}`.

**No HTML escaping.** Log lines are not HTML, so `{{after.name}}` renders the
value unchanged (the legacy reaction escaped `"`, `<`, `&` and so on).

**Routing.** The shared rule of every templating reaction
(`drasi_template_common::routing`), resolved once per output alias at
construction and used by validation too. Per operation group, the first of
the route named as the full alias, the route named as its last dotted
segment and `defaultTemplate` that defines the operation is used; otherwise,
or when that template is empty, the configured `format`. Every route must be
the full alias or last dotted segment of at least one bound output.

**Render failures.** A template that passes validation can still fail at render
time (for example `{{lookup after}}` with a missing argument). The
`renderFailurePolicy` decides:

- `fallback` (default, legacy behaviour): the change is emitted in the
  configured `format` and a `warn` record names the output, sequence, operation
  and error. The input completes. A failure is never retried.
- `strict`: `handle` fails, and nothing from that input is emitted, because
  every change is rendered before any line is written. The host then applies
  its own failure handling to the input. Because the failure is deterministic,
  use `strict` only when a stalled pipe is preferable to an unformatted line.

## Delivery profile

Completion is `Handled`. `handle` returns `Ok` only after every line of the
input was emitted:

- `log` output: every record was passed to the `log` facade. Loaded as a
  plugin library, the SDK's logging bridge forwards each record to the host's
  logger (the host installs it when it loads the library, with the level it had
  then); statically linked, the reaction shares the host's facade. The facade
  cannot report failures, and the host's logger decides whether, when and where
  records are written (including its own buffering and level filtering).
- `stdout`/`stderr` output: all lines of the input were written in one
  `write_all` and flushed by the stream's writer thread (one per stream, shared
  by every log reaction in the process or library). `handle` awaits that write
  without blocking the async runtime and stays cancellable; a write already
  queued is not cancelled. A write or flush error (for example a closed pipe)
  fails the input transiently, and the graph retries it in place.
- A template that fails under `renderFailurePolicy: strict` is a permanent
  failure: `onPermanentFailure` decides whether the reaction stalls (default) or
  skips and counts the input (see the
  [delivery-failure model](../REACTION-GUIDE.md#delivery-failures)).

Delivery is at-least-once. A crash or failure after some or all lines were
written, but before the host recorded completion, causes the input to be
delivered again, and its lines appear twice. Nothing is lost while the host
retains the input. A stalled reader of a stdout/stderr pipe stalls the reaction's
input (it keeps waiting for its write) but never a runtime thread, and Stop
can still abort it.

## Lifecycle

| Hook | Behaviour |
|---|---|
| construction | Parses the configuration, binds outputs from the declared incoming edges, compiles and validates all templates and resolves routes. Any error fails construction. |
| `initialize` | Nothing to bind; succeeds. |
| `start` | Opens input handling. A Start whose cancellation was already requested returns `Cancelled` and leaves the reaction startable. A second Start while running is refused. |
| `pause` | The reaction has no worker, and `handle` completes before returning, so Pause succeeds once the host has settled the in-flight `handle` (host-driven pause). Input offered while paused is refused. |
| `resume` | Accepts input again. |
| `stop` | Closes input handling. Nothing is buffered, so `Drain` and `Abort` are identical and complete at once. Stop before Start succeeds. Input offered while stopped is refused. |
| `dispose` | The reaction owns no state; the lines belong to the destination. `Preserve` and `Erase` are idempotent no-ops (`erases_owned_state` is declared so removal can request Erase). Refused while running. |

## Management

The factory plans updates (`Factory::update_planner`) and the live object
exports `PluginManagement`. Supported modes are `InPlace` and `Recreate`.

| Change | Boundary |
|---|---|
| `routes`, `defaultTemplate`, `format`, `includeHeader`, `level`, `target`, `output`, `renderFailurePolicy` | Pause (InPlace) |
| `outputs` aliases, `onPermanentFailure`, or the incoming bindings (`current.inputs != proposed.inputs`) | Replace (Recreate) |

Assessment validates the proposed configuration exactly as construction would
(against the proposed inputs when the request carries them, otherwise templates
only), so an invalid template or route is an assessment error, never a
Replace. `apply` re-parses both configurations, refuses when the current
configuration no longer matches the live one or the plan has changed, requires
a completed Pause (or a stopped reaction), builds the new renderer completely, and
only then swaps it in. A refused apply leaves the reaction unchanged.

## Security

Templates and configuration are trusted operator input. Lines contain change
data verbatim, including any sensitive property values; the reaction performs no
redaction. Choose `output` and the host logger accordingly.

## Differences from the legacy log reaction

| Legacy (`reactions/log`) | Plugin |
|---|---|
| Always `println!` to stdout | `output`: `log` (default, with `level` and `target`), `stdout` or `stderr` |
| Header line per query result | Optional `includeHeader` |
| Context: `query_id`, `query_name`, `input_alias`, `operation`, `before`, `after`, `data` | Truthful-change context (see CONFIGURATION.md) |
| Operations `ADD`, `UPDATE`, `DELETE` | `ADD`, `REPLACE`, `PATCH`, `DELETE`; `updated` templates serve `REPLACE` and `PATCH` |
| Dotted-suffix routes accepted by validation, never applied | One shared rule (full alias, last dotted segment, default) in validation and lookup |
| Templates parsed per message | Compiled once at construction |
| Unknown helpers failed only at render | Rejected at construction |
| Render error: debug log, compact fallback | `renderFailurePolicy` (`fallback` default with a warning, or `strict`) |
| HTML-escaped values | No escaping |
| Durable reaction checkpoint | None: the graph pipe owns retry and replay |
