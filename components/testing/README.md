# drasi-test-components

Deterministic test components with no external dependencies: real plugins on
the plugin SDK, loaded through the Host SDK like any other, for tests of
component graphs and of changes to their configuration. No production
registry includes them, and the crate is not published. They are one crate
because they are one family: a test drives them together through one
in-process control (`control`) and computes what it expects from one script
(`script`).

Every kind's fields, defaults and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md).

| Kind | Role | What it does |
|---|---|---|
| `drasi.source/test-sequence` | source | Emits a scripted sequence of row inserts, updates and deletes, one step at a time when a test asks |
| `drasi.bootstrap-provider/test-sequence` | bootstrap provider | Serves the rows of its source's last emitted step |
| `drasi.continuous-model/test-keyed-total` | continuous model | A per-group running total on the SDK's stateful continuous model runtime |
| `drasi.continuous-model/test-map-filter` | continuous model | A stateless filter and map |
| `drasi.reaction/test-recorder` | reaction | Records every change it receives, then completes it (`handled`) |
| `drasi.reaction/test-delivery-recorder` | reaction | The same, with the host's delivery tracking (`delivery`) |
| `drasi.reaction/test-results-view` | reaction | Holds the current results of its inputs, starting from their producers' current contents |

## Claims

What each kind declares (`Factory::declare`, within its kind's lists); the
plan tables below are the change marks its fingerprints follow.

| Kind | Provides | Requires |
|---|---|---|
| `drasi.source/test-sequence` | `outputIdentity(volatile)` on `out`; with its state on a store with `persistence`, also `persistence`; through a persistent `admission` journal instead `persistence` and `outputIdentity(durable)` and `replay` on `out` | — |
| `drasi.continuous-model/test-keyed-total` | the SDK stateful continuous model's (`continuous_model::declare`): on persistent processing `persistence`, `outputIdentity(durable)`, `replay`; on volatile processing `outputIdentity(volatile)` | — |
| `drasi.continuous-model/test-map-filter` | `outputIdentity(volatile)` on `out` | — |
| `drasi.reaction/test-recorder`, `drasi.reaction/test-results-view` | — | — (a results view takes its producers' contents when they have them) |
| `drasi.reaction/test-delivery-recorder` | — (its progress is in the resource bound to `delivery`) | `exactlyOnceDelivery` on `in` |

## The script

Step `n` of a sequence source is a pure function of its `seed`, `keys`,
`groups`, `n` and the rows the earlier steps left (`script::step`): it
inserts, replaces or deletes one row `k<i>` (`i < keys`) with properties
`key`, `group` (`g<i mod groups>`) and `value` (1 to 100), labelled `label`.

## Test control

`control::source(id)` controls the sequence source with component ID `id`:
`emit(n, timeout)` asks for `n` more steps and waits until they are emitted,
`request(n)` asks without waiting (for steps during a change), and
`published()` is the last emitted position and rows. Nothing is emitted that
was not asked for, so a source's output never depends on a clock.
`control::recording(id)` is what the recorder with component ID `id`
received: every change in order with its before and after image, the
envelope's stream and sequence, the delivery ID (delivery recorder) and which
constructed object received it. Entries are keyed by component ID: a
component recreated with the same ID finds the same entry, and one with a new
ID starts a new one. `control::results_view(id)` is the results view with
component ID `id`: `results()` its current results by input, `of(producer)`
those of one producer's outputs, `rows(producer)` those as JSON rows (each
element's properties) and `wait_rows(producer, condition, timeout)`,
`events()` every change it applied in order,
`subscribe()` its later changes, and `wait_until(condition, timeout)`. A
statically linked plugin shares them with the test; a dynamically loaded
library has its own.

## Sequence source

Each step is one envelope; its record namespace is its component ID.

- Without `admission`, the host pulls each step. The source keeps its
  position and rows in its component state; when that state does not survive
  (a memory store), a recreated source resumes at the position it last
  published, as a live reader resumes at its external system's head. A
  subscriber's starting state comes from `drasi.bootstrap-provider/test-sequence`, named
  as the source's `bootstrap` provider, which serves the rows of the last
  emitted step.
- With `admission`, a worker admits each step to the source's journal under
  the source's own producer, with the position as the producer sequence and
  the state in the same transaction, so a crash neither loses nor repeats a
  step. Subscribers read the journal from its start.

| Setting | Update |
|---|---|
| `seed`, `label` | in place, for later steps |
| `keys`, `groups` | restart |

## Keyed total

Keeps the latest image of every input element and, per value of `groupBy`,
the sum of `sum` times `scale` and the element count, and publishes one node
per group (ID the group; `group`, `total`, `count`; labelled `label`). An
update of an element it does not hold counts as an insert, and a delete of
one it does not hold changes nothing. Its state is durable on a durable store
and volatile on a memory store.

| Setting | Plan |
|---|---|
| `label` | in place, preserve (later outputs carry the new label) |
| `tag` (free text) | recreate, preserve |
| `groupBy`, `sum`, `scale` | recreate; rebootstrap when `bootstrap` is set, else reset |

## Map-filter

Passes the changes of the elements `k<n>` with `n mod modulus = remainder`,
relabels them `label` and multiplies `value` by `scale`. It keeps element
identities, keeps no state and supplies no starting state.

| Setting | Plan |
|---|---|
| `modulus`, `remainder` | in place (later changes use the new rule) |
| `scale` | restart |
| `label` | recreate |

## Recorders

Both record every change in order. With `journal`, each record is also
appended to that file as a JSON line before the input completes, and a
started recorder whose in-process recording is empty reads the file back, so
a test can read what a process that crashed received
(`recorder::read_journal`).

| Setting | Plan |
|---|---|
| `note` | in place |
| `journal` | restart |
| `onPermanentFailure` | recreate |

## Results view

Declares its input `in` a snapshot input (`Capabilities::snapshot_inputs`),
so the graph connects it to its producers' current contents like a
continuous model's bootstrap: at each start it receives each producer's current
contents as its starting state, then the changes after them, with no gap and
no duplicate. `bootstrap: none` (or an input's `initialState: false`) makes it
start empty and follow changes. It keeps each input's results by stream, each
element by namespace and ID: the first snapshot of an input in an activation
replaces what it holds for that input and later ones add to it; an insert or
a replace sets an element, a patch updates it and a delete removes it. It
takes its input bindings and drops an input that is no longer bound. Each
event it applies (`Replaced`, `Changed`, `Disconnected`) is kept in order and
sent to subscribers. A producer with no state (a map-filter) gives it an empty
starting state. With `journal`, each event is also appended to that file as
one JSON line before the view applies it (`results_view::read_journal` reads
them back), so a test can read a view that runs in another process.

| Setting | Plan |
|---|---|
| `note` | in place |
| `journal` | restart |
| `onPermanentFailure` | recreate |

## Where it is used

The Host SDK's `migration` test target runs graphs of these components beside
an oracle that simulates the graph from the script, through configuration
changes of every kind, and compares each results view with its producer's
current contents.
