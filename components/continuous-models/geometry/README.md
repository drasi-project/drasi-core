# Continuous Geometry (planar)

`drasi-continuous-model-geometry` provides `drasi.continuous-model/geometry`
(implementation `"1"`, configuration version `1`). It reads planar geometries
from graph-change records and groups them into named **sets**. For every pair
of members that satisfies a configured spatial **relation**, it maintains one
relation record. Both `in` and `out` use the standard `GraphChangeCodec`, so any
source or query can feed it.

```sh
cargo build -p drasi-continuous-model-geometry --features dynamic-plugin
```

Load the resulting plugin library through the Host SDK, or use `plugin()` /
`ContinuousGeometryFactory` for plugin SDK registration. It depends only on the
plugin SDK, the contracts and [`geo`](https://docs.rs/geo).

Geometry is a stateful continuous model. It runs on the same runtime as the
[Continuous Query](../query), described in the
[continuous model guide](../STANDARD.md#stateful-continuous-models),
and requires host-owned processing.

## Configuration

Every field, default, the set and relation syntax and an example definition
are in [CONFIGURATION.md](CONFIGURATION.md). It also accepts the runtime's
shared options (`recovery`, `resetConfiguration`, `outboxCapacity` and the
derived `bootstrap`, `volatile` and `publication`).

### Invalid geometry

A geometry is invalid if any of these hold:
- a coordinate is non-numeric or non-finite;
- an edge is shorter than `epsilon`;
- a line string has fewer than 2 points, or a ring has fewer than 3 distinct
  vertices;
- a ring encloses no area (its mean width is at most `epsilon`), or is open
  when closure is required;
- it fails `geo`'s validity checks (for example, a self-intersecting ring or a
  hole outside its exterior);
- it has more than `maxVertices` vertices.

## Semantics

- **Incremental evaluation.** Each input batch changes retained members. Only
  pairs involving a changed member are re-evaluated. A bounding-box prefilter
  skips exact distance and topology tests for distant pairs. The output batch
  holds deletes first, then inserts and replaces. A record whose label and
  properties are unchanged is not re-emitted, and a batch that changes no
  record publishes nothing. Output is ordered by relation and member key, so
  it is deterministic regardless of input order.
- **Patches.** `Update` changes are merged onto the retained full image. A patch
  for a set member with no retained image is an error. A patch for an element
  outside every set is ignored. Deleting an unknown element is ignored.
- **Invalid records.** Invalid geometry, keys and threshold properties are
  handled per `invalidGeometry`:
  - `fail` rejects the whole batch and leaves the state unchanged.
  - `skip` excludes the record from the set and retracts its relations.
  - `report` also emits an `errorLabel` node with id `["error", set, namespace,
    elementId]` and properties `set`, `element` and `error`. The node is
    retracted when the record is fixed or removed.
- **Bounds.** A batch that would retain more than `maxElements` set members,
  or produce more than `maxOutputs` records, fails with the state unchanged.
  Elements outside every set do not count. Pair evaluation is a linear scan
  over the other set, bounded by these limits. An R-tree index (`rstar`) is
  intentionally not used, because it would add a dependency.
- **Inputs.** Only graph changes are evaluated. A scheduled (`Future`)
  change is rejected.
- **Updates.**
  - Changing `stream` is unsupported, and so is changing the shared options
    other than `outboxCapacity`, which may only grow in place.
  - Changing `limits`, or switching `invalidGeometry` between `fail` and
    `skip`, is applied in place at a Pause (state preserved). If the retained
    state already exceeds the new limits, the update is assessed as a
    reconstruction instead.
  - Every other change, including changed input bindings, reconstructs the
    continuous model. A continuous model can only emit in response to input, so it
    cannot emit the retractions a semantic change implies. With `bootstrap`
    it initializes from its input again; otherwise it starts empty.

## Storage, bootstrap and recovery

The continuous model retains the current full image of every set member's input in
the host element index, and each input's memberships and every emitted record
in private tables. When it starts, it rebuilds its members, their shapes and
the pair index from them; it never re-evaluates relations to recover records
it already emitted. Arrival order decides which input owns a duplicated key,
so memberships are stored rather than derived again. Retained state must fit
the configured `limits` when the continuous model starts.

With a persistent processing provider this state survives restart and
reconstruction. The continuous model replays unconfirmed output and continues from
its committed input position. With `volatile` or an in-memory provider, state
is held in memory and each initialization publishes a new output epoch.

With `bootstrap`, it initializes from its bound bootstrap provider or from the
connected input's current state. `out` supports current-state,
snapshot-and-follow and replay reads. After a gap in its input's retained
history, `autoReset` with a connected input rebuilds the records from that
input's current state and publishes only the keyed difference, so a running
dependent follows the correction without a reset. A dependent that installed
the empty output before the first input connected receives the first input's
records the same way. A rebuild that would strand a running dependent is
refused. A crash during a rebuild either keeps the old records and retries, or
completes the installed rebuild and publishes the owed difference. Deleting
the component's owned resources erases its retained state.

## Example: move-a-wall obstructions

The [example configuration](CONFIGURATION.md#example) reproduces the move-a-wall demo's geometry component.
Two upstream continuous queries flatten the scene into footprint rows, and the
continuous model's output feeds the existing `obstructions` query (`MATCH
(o:Obstruction)`) unchanged.

```yaml
# Journey ⋈ Cart, with result label JourneyFootprint
joins:
  - id: USES
    keys:
      - {label: Journey, property: cart_id}
      - {label: Cart, property: id}
query: |
  MATCH (j:Journey)-[:USES]->(c:Cart)
  WHERE j.active AND c.active
  RETURN j.id AS journey_id, c.id AS cart_id, j.points AS points,
         c.radius AS radius, c.clearance AS clearance

# Active obstacles, with result label ObstacleFootprint
query: |
  MATCH (o:Obstacle) WHERE o.active
  RETURN o.id AS obstacle_id, o.vertices AS vertices
```

Deactivating a journey, cart or obstacle removes its footprint row, which
retracts its obstructions. The tests replay the demo's fixture and wall sweep,
including the tangent and just-clear positions. They compare each step with
the demo's own calculation.
