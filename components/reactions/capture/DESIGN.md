# Capture reaction: design

`drasi.reaction/capture` writes every input envelope to a file as one JSON
frame per line. It is for tests, demos and recording a pipeline's output.
[CONFIGURATION.md](CONFIGURATION.md) lists its settings.

## Purpose and scope

The reaction accepts the standard graph-change schema on `in` from any
producer: a source, a continuous model or a query. It does not decode or
project the changes: each frame is the complete envelope as `EnvelopeCodec`
encodes it, so a test can decode it again and compare it with what was sent.
It keeps no state of its own and owns nothing outside the Host; the file
belongs to the operator.

| Piece | Location | Responsibility |
|---|---|---|
| `CaptureReactionFactory` | `src/lib.rs` | Metadata, declaration, construction |
| `CaptureReactionConfig` | `src/config.rs` | Fields, defaults and the published schema |
| `CaptureReaction`, `Output` | `src/component.rs` | Lifecycle, the open file and its complete-frame length |

## The file

One line per input: the envelope encoded by `EnvelopeCodec` (graph-change
schema registered, envelopes up to 64 MiB), followed by `\n`. Start truncates
the file unless `append` is set. With `append`, Start first cuts the file back
to its last newline, so a partial frame left by a process that stopped in
the middle of a write never runs into the next one.

## Delivery profile

`Handled`: `handle` returns `Ok` after `write_all` and `flush` of the frame
completed. That is not `fsync` durability: a host crash can lose frames the
operating system had not yet written. An input handled just before a crash,
whose completion the Host had not recorded, is written again when it is
redelivered. Nothing is deduplicated: a replay appends duplicates.

## Partial frames

The reaction tracks the length of its complete frames (`Output::committed`).
Before every write it cuts the file back to that length when the previous
write failed or was cancelled. A `handle` the Host drops at an await (an
aborting Stop or a deadline) may leave part of a frame; the next write, or
Stop, removes it, so the graph's in-place retry of the same input never
follows a partial frame.

## Failures

A write or flush error (a full disk, a revoked permission) is transient: the
error carries no `DeliveryFailure`, so the graph retries the same input in
place. Nothing in the input can make it permanently undeliverable, so
`onPermanentFailure` is published as every reaction's is but never applies.
An input on another port is an error.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: construction checked the configuration and nothing is opened before Start |
| `start` | Refuses a second Start; returns `Cancelled` when already cancelled; opens the file within the Start scope (truncating it, or cutting it back with `append`). A missing directory fails the Start |
| `pause`, `resume` | Nothing: the reaction is Host-driven and has no worker |
| `stop` | Cuts back a partial frame, flushes and closes the file; Drain and Abort are the same. Stop before Start succeeds |
| `dispose` | Nothing: the reaction owns no state, so `Erase` removes nothing |

## Management

The reaction declares no management. Every field is marked `runtime`: a
change rebuilds the reaction, and the new object opens the file at its Start.

## Security

The reaction writes to the path it is given with the permissions of the
process. It opens nothing else.

## Observability

The reaction logs nothing; the Host records each delivery and failure.

## Limitations

- No `fsync`: `Handled` means flushed to the operating system.
- No deduplication: a replay appends the same frames again.
- One file; no rotation.
