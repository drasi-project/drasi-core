# Continuous Geometry: configuration

`drasi-continuous-model-geometry` reads planar geometries from graph-change records,
groups them into named sets, and maintains one relation record for every pair
of members that satisfies a configured spatial relation. It is a stateful
continuous model. What it does is in the [README](README.md); the checklist
it meets is the [continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.continuous-model/geometry` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. The
**Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default, and derived settings never count as a change.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `stream` | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it. It cannot change by update |
| `sets` | array | required | state | Named roles, at least one. Every set is used by a relation |
| `relations` | array | required | state | Relations between two sets, at least one |
| `epsilon` | number | `1e-7` | state | Non-negative tolerance for distance comparisons, ring closure, zero-length edges and degenerate rings |
| `ringClosure` | `auto` or `required` | `auto` | state | `required`: every ring repeats its first coordinate, as GeoJSON does |
| `invalidGeometry` | `fail`, `skip` or `report` | `fail` | state | Per-record handling of invalid geometry, keys or threshold properties. Switching between `fail` and `skip` is applied in place |
| `errorLabel` | string | `GeometryError` | state | Label of the error records `report` emits |
| `limits` | `{maxElements, maxVertices, maxOutputs}` | `{10000, 4096, 100000}` | live | Resource bounds, each `1..=10000000`. Applied in place unless retained state already exceeds them |
| `bootstrap` | boolean, derived | — | — | True when the component's `bootstrap` names a provider or an input supplies starting state |
| `volatile` | boolean, derived | — | — | True when the component's `stateStore` is volatile (`memory`) |
| `publication` | `atomic` or `nonAtomic`, derived | `atomic` | — | The component's `publication` |
| `recovery` | `strict` or `autoReset` | `strict` | runtime | What happens to retained state that cannot be reused. `autoReset` requires `bootstrap` |
| `resetConfiguration` | boolean | `false` | runtime | Reset retained state when the configuration changed |
| `outboxCapacity` | integer | `1` | live | Committed outputs retained for replay and restart delivery, at least 1. It may only grow in place |

### Sets

`{name, label, where?, key?, geometry}`. An input element belongs to a set
when it carries `label` and every `where` property equals the given JSON value
(numbers compare numerically); it may belong to several. `key` names a
property holding the member's identity (a nonempty string or an integer),
unique within the set; without it the identity is the element ID. A duplicate
key is an invalid record, and it is not retried when the original holder
leaves until it changes again. Elements in no set are not retained.

| `geometry` | The property holds |
|---|---|
| `{type: point, property}` | `[x, y]` or `{x, y}` |
| `{type: point, x, y}` | Nothing: `x` and `y` name two numeric properties |
| `{type: lineString, property}` | An array of at least two coordinates |
| `{type: polygon, property}` | One ring of coordinates, or an array of rings (exterior first, then holes) |
| `{type: geoJson, property}` | A GeoJSON `Point`, `MultiPoint`, `LineString`, `MultiLineString`, `Polygon` or `MultiPolygon`, or a `Feature` holding one. Extra ordinates are ignored |

Any property may hold the same value as JSON text.

### Relations

`{name, left, right, predicate, threshold?, label, properties?, copyLeft?, copyRight?}`.
A relation may pair a set with itself; pairs are ordered and never pair a
member with itself.

| `predicate` | Holds when |
|---|---|
| `withinDistance` | distance(left, right) ≤ threshold + `epsilon`; touching counts |
| `intersects` | The geometries share any point |
| `contains` | Left contains right (DE-9IM) |
| `within` | Left is within right (DE-9IM) |

`threshold` is required by `withinDistance` and accepted only there:
`{constant?, left?: [property…], right?: [property…]}`. A pair's threshold is
`constant` plus the named left properties plus the named right properties,
each a finite non-negative number.

Each satisfied pair is one node with the relation's `label` and element ID
`["relation", name, leftKey, rightKey]`. `properties` names the generated
properties; `null` or an omitted name leaves one out:

| Property | Default name | Value |
|---|---|---|
| `id` | `id` | `"<leftKey>/<rightKey>"` |
| `relation` | omitted | The relation name |
| `leftKey`, `rightKey` | omitted | The member keys |
| `distance` | omitted | Euclidean distance, a float |
| `threshold` | omitted | The evaluated threshold (`withinDistance` only) |

`copyLeft` and `copyRight` map output property names to member property names.
Every output property name is unique.

## Example

```yaml
sources:
  scene: {kind: drasi.source/sqlite-changes, config: {path: data/scene.db, tables: [Journey, Obstacle]}}
continuousModels:
  journey-footprints:
    kind: drasi.continuous-model/query
    inputs: [scene]
    config:
      query: "MATCH (j:Journey) WHERE j.active RETURN j.id AS journey_id, j.points AS points, j.radius AS radius, j.clearance AS clearance"
      result: {label: JourneyFootprint}
  obstacle-footprints:
    kind: drasi.continuous-model/query
    inputs: [scene]
    config:
      query: "MATCH (o:Obstacle) WHERE o.active RETURN o.id AS obstacle_id, o.vertices AS vertices"
      result: {label: ObstacleFootprint}
  obstructions:
    kind: drasi.continuous-model/geometry
    inputs: [journey-footprints, obstacle-footprints]
    config:
      sets:
        - {name: journeys, label: JourneyFootprint, key: journey_id,
           geometry: {type: lineString, property: points}}
        - {name: obstacles, label: ObstacleFootprint, key: obstacle_id,
           geometry: {type: polygon, property: vertices}}
      relations:
        - name: obstruction
          left: journeys
          right: obstacles
          predicate: withinDistance
          threshold: {left: [radius, clearance]}
          label: Obstruction
          properties: {id: id, leftKey: journey_id, rightKey: obstacle_id, distance: distance_m}
```

## Capabilities

| Kind | Provides | May provide | May require | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.continuous-model/geometry` | `startingState` on `out` | `persistence`; durable or volatile output identity; `restartableOutput`, `replay` and `atomicCommit` on its output | `persistence` of the `processing` slot; `restartableOutput` of each input; `stableComponentIds` | the component's ID | in place: `limits`, `fail`/`skip`, `outboxCapacity` growth |

In memory its output has a volatile identity; on a persistent store it has a
durable identity with `replay` (and `atomicCommit` under atomic publication).
`out` serves current-state, snapshot-and-follow and replay reads.
