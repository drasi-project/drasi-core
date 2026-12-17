# Continuous Scheduler

`drasi-continuous-model-scheduler` provides `drasi.continuous-model/scheduler`
(implementation `"1"`, configuration version `1`). Its input is **schedules**:
`Schedule` nodes, carried as graph changes, so an application can add, change
and remove them while it runs, or keep them in a database a Drasi source
follows. Its output is **fires**: a `Fire` row each time a schedule comes due,
carrying the time it was due, and a `ScheduleStatus` row per schedule. Both
`in` and `out` use the standard `GraphChangeCodec`.

```sh
cargo build --locked -p drasi-continuous-model-scheduler --features dynamic-plugin
```

Load the resulting plugin library through the Host SDK, or register `plugin()`
/ `ContinuousSchedulerFactory` statically:

```rust,ignore
plugins.register_plugin(PluginLibrary::from_definition(
    drasi_continuous_model_scheduler::plugin()?,
)?)?;
```

`validate_schedule(properties, default_time_zone, since_ms)` checks a
schedule's properties exactly as the scheduler checks a `Schedule` node (the
scheduler runs the same code), and names the property at fault, so an
application can refuse an invalid schedule before it writes it.

The crate depends on the plugin SDK, [croner](https://docs.rs/croner) (cron
occurrences, pinned) and [jiff](https://docs.rs/jiff) with the IANA time zone
database bundled (release `2026f`), so every build computes the same times and
static binaries need no zone files.

It is a stateful continuous model on the
[shared runtime](../STANDARD.md#stateful-continuous-models): each fire commits
together with its schedule's advance and the output, unconfirmed output
replays after a restart with the same fire IDs, and the scheduler fires again
only after its previous output is confirmed. It requires host-owned
processing; use a persistent store (such as RocksDB) for schedules that
survive a restart.

## Review status

The known default-time-zone update defect is unresolved: `ScheduleStatus`
can remain stale after `defaultTimeZone` changes. Decomposition preserves
the implementation and does not establish component acceptance.

## Schedules in

A `Schedule` node (the label is `scheduleLabel`) is one schedule, and its
element ID is the schedule ID. Nodes with other labels, and relations, are
ignored, so the input can carry other data. A node that loses the label is a
deleted schedule.

| Property | Meaning |
|---|---|
| `cron` | Five fields: minute, hour, day of month, month, day of week. Ranges, lists, steps, names, `L`, `W`, `#` and nicknames such as `@hourly`. Day of month and day of week combine with OR, as in Vixie cron; `+` before the day of week requires both |
| `at` | A local date and time, `YYYY-MM-DDTHH:MM[:SS]`, in the schedule's zone (or an RFC 3339 time with an offset, or a date-time value) |
| `after` | A whole number and `s`, `m`, `h` or `d` (24 hours), counted from the change that set it |
| `timeZone` | IANA zone of `cron` and `at`; default `defaultTimeZone` |
| `startAt`, `endAt` | Inclusive bounds of a `cron` schedule, in the form of `at`; after `endAt` it retires |
| `catchUp` | `latest`, `all` or `none`: which missed times fire; default `catchUp` |
| `jitter` | A duration: each fire is delayed by an offset between zero and it, the same after a restart |
| `enabled` | `false` keeps the schedule without firing it |

A schedule has exactly one of `cron`, `at` and `after`. Properties named in
`carry` are copied to each fire.

- **When times start.** A `cron` schedule's times are those after the
  effective time of the change that set its timing (or enabled it again). An
  `at` names its own time, and `after` counts from the change that set its
  value; a change to another property does not move it.
- **Times already past.** A one-time `at` or `after` that has passed when it
  is set is a missed time (below): under the default `latest` it fires at
  once.
- **Changes.** Changing the timing fires the new timing's times after the
  change; changing another property keeps the next fire. A schedule's nominal
  times strictly increase, so the same time never fires twice. While
  disabled, no time fires or counts as missed.
- **Deletes.** Deleting a schedule deletes its latest fire and its status.
- **Invalid schedules.** A schedule that cannot be read does not fail the
  scheduler: its status has `state: invalid` and the `error`, and it never
  fires. A cron pattern with no time in the ten years after it starts, such
  as `0 0 30 2 *`, is invalid. Beyond `maxSchedules` valid schedules, a new
  schedule is invalid; it is checked again when it changes. A schedule ID that
  ends in `@` and a UTC time (the form of fire IDs) is ignored.
- **One owner.** Schedule IDs are unique across the scheduler's inputs: a
  node from another input with an ID one input already owns is ignored.

## Fires out

The output holds each schedule's latest fire. A fire adds its `Fire` row, and
the same output deletes the schedule's previous fire, so the output keeps one
fire row per schedule while every fire still reaches readers as an add.

| Property | Value |
|---|---|
| Element ID | `{scheduleId}@{scheduledFor}`, such as `morning@2026-12-08T17:00:00Z` (milliseconds only when the time has them). It identifies the fire: a replayed fire has the same ID |
| `scheduleId` | The schedule's ID |
| `scheduledFor` | The nominal time, a date-time at UTC |
| `scheduledForLocal` | The nominal time with the schedule zone's offset |
| `timeZone` | The schedule's IANA zone |
| `firedAt` | The physical time it fired, at UTC |
| `latenessMs` | `firedAt` minus `scheduledFor`, including any jitter |
| `missed` | How many earlier times of the schedule did not fire, under its catch-up policy |
| Carried properties | As `carry` names them, from the schedule's current image |

With `publishStatus`, the output also holds one `ScheduleStatus` row per
schedule (element ID: the schedule ID) with `scheduleId`, `state` (`waiting`,
`retired`, `disabled` or `invalid`), `timeZone`, `nextFireAt` (when it next
fires, jitter included, with its zone's offset), `lastScheduledFor`,
`lastFiredAt`, `fireCount`, `missedCount` and `error`; absent values are null.

Output rows take the scheduler's component ID as their namespace. Each
output's effective time is its `firedAt` (for input-driven changes, the
input's), never earlier than the previous output's, so pipelines that merge
streams by time never see a fire as late.

### Consumers that act on every fire

A consumer acts on the fires its changes add; the deletes only make room. The
scheduler outputs its next fire only after its previous output is confirmed.
A graph confirms an output when every subscriber's pipe has **accepted** it,
not when the subscriber has handled it, so:

- over the default volatile pipe, the scheduler can be up to the pipe's
  capacity ahead of a consumer, and a crash loses the fires the pipe accepted
  but the consumer had not handled (its next snapshot shows only each
  schedule's latest fire);
- a consumer that must act on every fire, such as Agent Activator's
  commitment writer, reads the output over a **persistent `qos` pipe**
  (`inputs: [{from: scheduler, pipe: {kind: qos, stateStore: <persistent>, capacity: N}}]`).
  Each output is appended to the pipe's journal before the scheduler is
  confirmed, the consumer's cursor advances only when it has handled an output
  (`completion: handled`), and after a crash the journal gives it again every
  output it had not handled, with the same fire IDs. The journal's capacity
  bounds how far the scheduler runs ahead.

A consumer that also starts from a snapshot input sees each schedule's latest
fire, and DrasiLib skips the redelivered fires that snapshot covers, unless
the reaction asks for them with `ApplicationReaction::with_covered_changes`
(they then arrive on its `covered` port).

## Firing

When the earliest due time passes, the runtime wakes the scheduler, which
fires everything due in one operation, earliest first, up to
`maxFiresPerOutput` fires (and schedules) per output; the rest drains in
further outputs as each is confirmed. For each due schedule it lists its times
from its next one up to now, decides which fire, and advances it to its next
time after them, or retires a one-time schedule.

### Missed times

A time is missed when the scheduler gets to it more than `missedAfter` after
it was due (jitter included): the scheduler was stopped, the clock jumped
forward, or the host stalled. Times that are not missed always fire. The
schedule's `catchUp` decides which missed times fire:

| `catchUp` | Missed times that fire |
|---|---|
| `latest` (default) | Only the latest, once |
| `all` | Each one, oldest first, up to the latest `maxCatchUp` |
| `none` | None: the schedule waits for its next time |

Each fire's `missed` counts the times that did not fire before it (a time
skipped under `none` is counted by the schedule's next fire). For a one-time
schedule, `latest` and `all` fire it late, and `none` retires it without
firing. A backlog of more than 10,000 times of one schedule fires from its
latest times, and the count of the earlier ones saturates.

### Time zones and daylight saving time

Times are computed in the schedule's zone with jiff and kept as UTC instants.
Recurrence follows croner's rules with `FixedTimeRule::NoWildcard`: a pattern
with no wildcard or step in its minute and hour fields is a fixed-time
pattern, so lists and ranges count as fixed times.

| Transition | Fixed time: `30 2 * * *`, `0 9,17 * * 1-5` | Interval: `*/15 * * * *`, `0 * * * *` |
|---|---|---|
| Clocks go forward (02:00 → 03:00) | Runs at 03:00 | Times in the gap are skipped |
| Clocks go back (02:00 → 01:00) | Runs once, the first time | Runs on both passes |

An `at` follows the fixed-time rule: in a gap it is the first valid time after
the gap (even when the gap ends at midnight), and in a repeated hour the first
pass. `after` is an exact duration. The next time is computed from the exact
previous nominal instant, which identifies the pass of a repeated hour. Each
schedule records the zone database release its next time was computed with;
a start with another release, or another `defaultTimeZone` for a schedule
without its own zone, computes its next time again.

### Clock

The scheduler reads the host's physical time, the same as Drasi's other
scheduled work, and never fires early. When the wall clock moves back, fires
wait; when it jumps forward, the times it skipped are missed times. A test
attaches a deterministic clock with DrasiLib's `ContinuousModelTestControl`
(`with_continuous_model_test_control_by_name`); see
[Test controls](../../../docs/reference/test-controls.md). The scheduler's
graph tests, which do, are in the Host SDK suites, because a plugin crate
never depends on DrasiLib
([`continuous_scheduler.rs`](../../host-sdk/tests/continuous_scheduler.rs)).

## Configuration

Every field, its default, range and change class, what a change of each
does, the kind's capabilities and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md). It also accepts the runtime's shared
options (`recovery`, `resetConfiguration`, `outboxCapacity` and the derived
`bootstrap`, `volatile` and `publication`).

Its factory declares it with `drasi_plugin_sdk::continuous_model::declare`, as
every stateful continuous model does. On a persistent store it requires
`restartableOutput` of its input, so the source of its schedules must give
restartable output or connect over a persistent channel. `maxFiresPerOutput`,
`maxSchedules` and a larger `outboxCapacity` apply in place; the other
settings apply when the scheduler is built again, and a change of the
labels, `publishStatus` or `carry` also rebuilds or resets its state.

## State, bootstrap and recovery

The scheduler retains each schedule's input image in the host element index
(a patch merges onto it) and each schedule's record in the private table
`schedules`: its definition, zone, zone database release, anchor, next and due
times, latest fire, counts and state. In memory it keeps an ordered set of
`(due, scheduleId)` and each schedule's progress, rebuilt from the table when
it opens; it reads a schedule's record only when that schedule is due.

With a persistent processing provider, schedules and their progress survive a
restart, and the scheduler replays an unconfirmed output with the same fire
IDs. After a restart, the times that came due while it was stopped follow
each schedule's catch-up policy. With `volatile` or an in-memory provider,
the schedules are lost on restart.

With `bootstrap`, it initializes from its bound bootstrap provider or the
connected input's current state. It reads only its schedule nodes, so it
declares `scheduleLabel` as the one node label it reads, and no relation
labels (`ComponentDescription::with_bootstrap_labels`): every bootstrap it
makes asks each producer for only those nodes. A label longer than a
bootstrap request can carry (1024 bytes) asks for everything. A rebuild after a gap in its input's
retained history (`recovery: autoReset`) re-reads the schedules into empty
private tables; the runtime keeps the state it replaces until the rebuild
commits, so each schedule keeps its progress from it (a schedule whose timing
is unchanged keeps its next time and counts), its latest fire row stays, and
a rebuild that changes nothing outputs nothing. Deleting the component's owned
resources erases its retained state.

## Limits

- **Memory.** Each schedule takes about 200 bytes in memory (the due-time set
  and its progress), so about 200 MB for a million schedules. The output holds
  at most one fire row and one status row per schedule.
- **Beyond about a million schedules.** Keeping only a window of the earliest
  due times in memory needs range reads over a private table, which the plugin
  SDK does not offer; route schedules to several scheduler instances by a hash
  of the ID instead.
- **Seconds.** Patterns have five fields; a seconds field is refused.
- **Time-gated conditions** (a time that gates record conditions) are left to
  consumers: a query can join the latest fire row with records.
