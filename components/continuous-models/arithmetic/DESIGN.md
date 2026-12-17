# Continuous Arithmetic: design

`drasi.continuous-model/arithmetic` computes `(value + add) * multiply` on one
integer property of each changed element and writes the number of batches
handled so far into `counterProperty`. This document describes how its
outputs are identified and how a subscriber resumes behind it. The
[README](README.md) describes what it computes and its profiles, and
[CONFIGURATION.md](CONFIGURATION.md) lists every setting.

## Architecture

| Piece | Location | Responsibility |
|---|---|---|
| `ContinuousArithmeticFactory` | `src/lib.rs` | Metadata, declaration, construction in the request's scope |
| `ArithmeticConfig` | `src/config.rs` | Fields, defaults, the rule that `field` and `counterProperty` differ |
| `ContinuousArithmetic` | `src/component.rs` | Lifecycle, the standalone `transform`, the transaction step |

## Output identity and progress

Standalone, each output envelope carries the model's own producer identity
and sequence (`GraphProducerProgress::annotate`), and the factory declares
`output_progress: Origin`: the model owns the progress boundary of its
outputs. Identity and progress name the same component, so a subscriber keys
its handled position on the model and resumes from the model's position.

The choice follows from what the outputs are. Each one is a record the model
computes and numbers, not a copy of an input record passed on:

- the calculated value replaces the input's value;
- `counterProperty` holds the model's own batch count, which is its output
  sequence;
- the count belongs to one object: a new object starts it again, so a replay
  of the same input through another object gives other records.

A relay would pass its input's identity and progress through instead, so
that a subscriber resumes from the source's position and the source replays
the rest. That is right only for outputs that are the input's records under
another name: a replay through any object then gives the same records. It
is not right here: replayed records would carry another object's batch
counts under the source's numbering.

The identity is scoped as the graph scopes it: it names the instance and
graph of the construction request (`CreateRequest::scope`), the component,
its output stream and the incarnation the graph assigns at the first start.
The same component in two graphs therefore has two identities. The object
keeps the identity and its sequence across a Stop and Start; a new object
starts a new numbering under a new incarnation, ordered after everything
earlier.

As a transaction step it emits no identity of its own: the host's
transaction derives the output from the input and owns its numbering,
commit and replay.

## Tests

- `src/component.rs`: the kit (`ContinuousModelConformance`, every volatile
  and transactional scenario on both Tokio flavours), the declaration and
  change classes, and `the_same_component_in_two_graphs_has_two_identities`.
- `components/host-sdk/tests/arithmetic_recovery.rs` (it needs DrasiLib, which the plugin must not depend on): a DrasiLib instance with a durable source, the model
  and a recorder behind a durable `qos` pipe. The recorder is recreated, and
  in a second test the instance restarts. Each source change reaches the
  recorder once, calculated, and the recorder resumes on the boundary the
  model declares. Without `Origin` the recorder would resume on the model's
  numbering while the declaration names the source's, and the test fails.
