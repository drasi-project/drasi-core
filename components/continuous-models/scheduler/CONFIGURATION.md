# Continuous Scheduler: configuration

`drasi-continuous-model-scheduler` reads schedules (`Schedule` nodes) from
graph-change records and outputs a fire each time one comes due, keeping each
schedule's latest fire and status. It is a stateful continuous model. What it
does is in the [README](README.md); the checklist it meets is the
[continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.continuous-model/scheduler` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. The
**Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default, and derived settings never count as a change.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `stream` | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it. It cannot change by update |
| `scheduleLabel` | string | `Schedule` | state | Label of the input nodes that are schedules, and the one label a bootstrap asks for |
| `fireLabel` | string | `Fire` | state | Label of the fire rows |
| `statusLabel` | string | `ScheduleStatus` | state | Label of the status rows; differs from `fireLabel` |
| `publishStatus` | boolean | `true` | state | Publish a status row for each schedule |
| `carry` | array of strings | `[]` | state | Schedule properties copied to each fire; none may be a property every fire carries |
| `defaultTimeZone` | string | `UTC` | runtime | IANA zone of schedules without `timeZone` |
| `catchUp` | `latest`, `all` or `none` | `latest` | runtime | Default policy for missed times |
| `missedAfter` | duration | `1m` | runtime | How late a time can fire before it counts as missed: a whole number and `s`, `m`, `h` or `d` |
| `maxCatchUp` | integer | `100` | runtime | Most missed times one schedule fires under `all`, `1..=10000` |
| `maxFiresPerOutput` | integer | `1000` | live | Most fires, and most schedules, in one output, `1..=100000` |
| `maxSchedules` | integer | `1000000` | live | Most valid schedules, `1..=100000000`; beyond it new schedules are invalid |
| `bootstrap` | boolean, derived | — | — | True when the component's `bootstrap` names a provider or an input supplies starting state |
| `volatile` | boolean, derived | — | — | True when the component's `stateStore` is volatile (`memory`) |
| `publication` | `atomic` or `nonAtomic`, derived | `atomic` | — | The component's `publication` |
| `recovery` | `strict` or `autoReset` | `strict` | runtime | What happens to retained state that cannot be reused. `autoReset` requires `bootstrap` |
| `resetConfiguration` | boolean | `false` | runtime | Reset retained state when the configuration changed |
| `outboxCapacity` | integer | `1` | live | Committed outputs retained for replay and restart delivery, at least 1. It may only grow in place |

The schema declares the values of `catchUp`, each limit's range and that
`carry` holds strings, so the graph refuses a definition that breaks them
when it binds. `declare` refuses every invalid value at its setting: those,
an unknown `defaultTimeZone`, a malformed `missedAfter`, an empty label,
`statusLabel` equal to `fireLabel`, and a `carry` entry (`carry[i]`) that is
empty, repeated or a fire property.

### Changes

- **live** (`maxFiresPerOutput`, `maxSchedules`, a larger `outboxCapacity`):
  the running scheduler takes the change in place, and it applies to later
  outputs. A lower `maxSchedules` keeps the schedules already accepted, even
  when they change; while the scheduler holds that many, a new schedule, or
  an invalid one that changes, is invalid.
- **runtime** (`defaultTimeZone`, `catchUp`, `missedAfter`, `maxCatchUp`):
  the scheduler is built again and keeps its retained state; the change
  applies to times that come due afterwards. A new `defaultTimeZone`
  computes the next time again of each schedule without its own zone, and
  the scheduler publishes each changed status row at once.
- **state** (the labels, `publishStatus`, `carry`): they shape the output,
  so a change recreates the scheduler and rebuilds or resets its state. The
  retained state's identity covers only these settings.

The output `stream` cannot change.

## Schedule properties

| Property | Form |
|---|---|
| `cron` | Five fields or a nickname (`@yearly`, `@annually`, `@monthly`, `@weekly`, `@daily`, `@hourly`) |
| `at` | `YYYY-MM-DDTHH:MM[:SS]` in the schedule's zone, or an RFC 3339 time with an offset |
| `after` | A whole number and `s`, `m`, `h` or `d` |
| `timeZone` | An IANA zone name (any ASCII case) |
| `startAt`, `endAt` | As `at`; `cron` only |
| `catchUp` | `latest`, `all` or `none` |
| `jitter` | As `after` |
| `enabled` | Boolean |

## Example

In a DrasiLib application's graph definition, where `schedules` is a source
of `Schedule` nodes and `writer` is an application reaction that must act on
every fire, so it reads the scheduler over a persistent `qos` pipe:

```yaml
stateStores:
  state: {kind: drasi.state-store/rocksdb, config: {path: state}}
continuousModels:
  activation-scheduler:
    kind: drasi.continuous-model/scheduler
    stateStore: state
    inputs: [schedules]
    config:
      defaultTimeZone: America/Los_Angeles
      catchUp: latest
reactions:
  writer:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{from: activation-scheduler, pipe: {kind: qos, stateStore: state, capacity: 64}}]
```

A schedule that calls every weekday at 9 a.m. in Los Angeles:

```json
{"cron": "0 9 * * 1-5", "timeZone": "America/Los_Angeles"}
```

## Capabilities

| Kind | Provides | May provide | May require | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.continuous-model/scheduler` | `startingState` on `out` | `persistence`; durable or volatile output identity; `restartableOutput`, `replay` and `atomicCommit` on its output | `persistence` of the `processing` slot; `restartableOutput` of each input; `stableComponentIds` | the component's ID | in place: `maxFiresPerOutput`, `maxSchedules`, `outboxCapacity` growth |

In memory its output has a volatile identity; on a persistent store it has a
durable identity with `replay` (and `atomicCommit` under atomic publication),
so the source of its schedules must give restartable output or connect over a
persistent channel. `out` serves current-state, snapshot-and-follow and
replay reads. It declares the labels it reads, `scheduleLabel` nodes and no
relations, so a bootstrap asks each producer for only those. It asks the Host
for a wakeup at its earliest due time, and it reads the Host's physical time,
or a test control's ([Test controls](../../../docs/reference/test-controls.md)).
Its graph tests are in the Host SDK suites
(`cargo test --locked -p drasi-host-sdk --test continuous_scheduler`).
