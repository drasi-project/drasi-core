// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The scheduling core.
//!
//! Each schedule's record is durable, in the private table `schedules`, and
//! commits with the output it changes. In memory, an ordered set holds
//! `(due, scheduleId)` for every waiting schedule, and a map each schedule's
//! progress (its timing's hash, anchor, next and latest times and counts),
//! both rebuilt from the table when the state opens. All times are Unix
//! epoch milliseconds.
//!
//! Applying input and firing both read and stage records first, then change
//! memory only after the records are staged, so a failed operation leaves
//! memory unchanged or fences the continuous model until the runtime reopens
//! its stored state.
//!
//! A rebuild re-reads the schedules into an empty table. The runtime keeps
//! the state it replaces until the rebuild commits, so the new state takes
//! each schedule's progress from it ([`State::seeds`]): a schedule whose
//! timing is unchanged keeps its next time and counts, and no schedule fires
//! a time at or before its latest fire again.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
};

use anyhow::{bail, Context, Result};
use drasi_plugin_sdk::continuous_model::{
    apply_inputs_where, get_value, get_values, set_value, ModelState, Rows,
};
use drasi_plugin_sdk::contracts::{sync::MutexExt, GraphChangeCodec};
use drasi_plugin_sdk::log;
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use serde::{Deserialize, Serialize};

use crate::{
    config::SchedulerConfig,
    recurrence::{self, CronPattern, Recurrence},
    schedule::{self, CatchUp, Definition, Timing},
};

/// The private table of schedule records, keyed by schedule ID.
pub(crate) const SCHEDULES: &str = "schedules";
/// The private table of the scheduler's own state.
const META: &str = "scheduler";
const OUTPUT_META: &str = "output";
/// Most nominal times one schedule enumerates in one round. A longer backlog
/// fires from its latest times, and its count of missed times saturates.
pub(crate) const ENUMERATION_LIMIT: usize = 10_000;

/// A schedule's state, as its status row reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    /// It has a next time.
    Waiting,
    /// It has no further time: a one-time schedule fired or was skipped, or
    /// a recurring one passed its `endAt`.
    Retired,
    /// `enabled` is false.
    Disabled,
    /// It cannot be read; `error` says why.
    Invalid,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Retired => "retired",
            Self::Disabled => "disabled",
            Self::Invalid => "invalid",
        }
    }
}

/// One schedule's durable state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    /// The input namespace that owns this schedule ID.
    pub(crate) namespace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) definition: Option<Definition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    /// The IANA zone its times are computed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) zone: Option<String>,
    /// The time zone database release `next` was computed with.
    pub(crate) tzdb: String,
    /// When its times start: the effective time of the change that set its
    /// timing (for `cron`, or enabled it again).
    pub(crate) since: u64,
    pub(crate) next: Option<u64>,
    /// `next` delayed by its jitter.
    pub(crate) due: Option<u64>,
    pub(crate) last_scheduled_for: Option<u64>,
    pub(crate) last_fired_at: Option<u64>,
    pub(crate) fire_count: u64,
    pub(crate) missed_count: u64,
    /// Times skipped since its latest fire; the next fire reports them.
    pub(crate) skipped: u64,
    pub(crate) state: Phase,
    /// Its status changed without an output: a start computed it again in
    /// another zone or zone database. The next scheduled output publishes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) restate: bool,
}

/// The output time of the latest output, kept so effective times never go
/// back.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct OutputMeta {
    effective: u64,
}

/// A schedule's progress, kept in memory for every schedule.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Progress {
    /// The hash of its timing (`None` while invalid).
    timing: Option<u64>,
    enabled: bool,
    since: u64,
    next: Option<u64>,
    due: Option<u64>,
    last_scheduled_for: Option<u64>,
    last_fired_at: Option<u64>,
    fire_count: u64,
    missed_count: u64,
    skipped: u64,
    phase: Phase,
}

impl Progress {
    fn of(record: &Record, engine: &Engine) -> Self {
        Self {
            timing: record.definition.as_ref().map(|definition| {
                definition.timing_hash(definition.zone_name(engine.default_zone()))
            }),
            enabled: record
                .definition
                .as_ref()
                .is_none_or(|definition| definition.enabled),
            since: record.since,
            next: record.next,
            due: record.due,
            last_scheduled_for: record.last_scheduled_for,
            last_fired_at: record.last_fired_at,
            fire_count: record.fire_count,
            missed_count: record.missed_count,
            skipped: record.skipped,
            phase: record.state,
        }
    }
}

/// The validated configuration in the form the core reads.
pub(crate) struct Engine {
    pub(crate) config: SchedulerConfig,
    namespace: Arc<str>,
    schedule_label: Arc<str>,
    fire_label: Arc<str>,
    status_label: Arc<str>,
    default_zone: String,
    catch_up: CatchUp,
    missed_after: u64,
}

impl Engine {
    pub(crate) fn new(config: SchedulerConfig, namespace: &str) -> Result<Self> {
        let default_zone = recurrence::zone_name(&recurrence::zone(&config.default_time_zone)?)?;
        Ok(Self {
            namespace: Arc::from(namespace),
            schedule_label: Arc::from(config.schedule_label.as_str()),
            fire_label: Arc::from(config.fire_label.as_str()),
            status_label: Arc::from(config.status_label.as_str()),
            catch_up: config.catch_up()?,
            missed_after: recurrence::parse_duration(&config.missed_after)?,
            default_zone,
            config,
        })
    }

    /// The namespace of the output rows: the continuous model's ID.
    pub(crate) fn namespace(&self) -> &str {
        &self.namespace
    }

    pub(crate) fn default_zone(&self) -> &str {
        &self.default_zone
    }

    /// Whether an input element is a schedule this scheduler reads.
    fn is_schedule(&self, element: &Element) -> bool {
        matches!(element, Element::Node { .. })
            && element
                .metadata()
                .labels
                .iter()
                .any(|label| **label == *self.schedule_label)
            && !schedule::reserved_id(&element.reference().element_id)
    }

    fn reference(&self, id: &str) -> ElementReference {
        ElementReference::new(&self.namespace, id)
    }

    fn metadata(&self, id: &str, label: &Arc<str>, effective: u64) -> ElementMetadata {
        ElementMetadata {
            reference: self.reference(id),
            labels: Arc::from([label.clone()]),
            effective_from: effective,
        }
    }
}

/// The open state.
#[derive(Default)]
pub(crate) struct State {
    /// `(due, scheduleId)` of every waiting schedule.
    index: BTreeSet<(u64, Arc<str>)>,
    /// Every schedule's progress.
    schedules: HashMap<Arc<str>, Progress>,
    /// How many schedules are valid, which `maxSchedules` bounds.
    accepted: usize,
    /// The effective time of the latest output.
    effective: u64,
    /// During a rebuild, the progress of the state it replaces.
    seeds: HashMap<Arc<str>, Progress>,
    /// Schedules whose stored status the output does not show yet
    /// ([`Record::restate`]).
    restating: BTreeSet<Arc<str>>,
}

impl State {
    /// The earliest due time: at once while a status waits to be published.
    pub(crate) fn next_due(&self) -> Option<u64> {
        if !self.restating.is_empty() {
            return Some(0);
        }
        self.index.first().map(|(due, _)| *due)
    }

    /// Whether a rebuilt state keeps `scheduleId`'s fire at `scheduled_for`.
    pub(crate) fn keeps_fire(&self, id: &str, scheduled_for: u64) -> bool {
        self.schedules
            .get(id)
            .is_some_and(|progress| progress.last_scheduled_for == Some(scheduled_for))
    }

    fn set(&mut self, id: Arc<str>, progress: Option<Progress>) {
        self.restating.remove(&id);
        if let Some(previous) = self.schedules.remove(&id) {
            if let Some(due) = previous.due.filter(|_| previous.phase == Phase::Waiting) {
                self.index.remove(&(due, id.clone()));
            }
            if previous.phase != Phase::Invalid {
                self.accepted = self.accepted.saturating_sub(1);
            }
        }
        if let Some(progress) = progress {
            if let Some(due) = progress.due.filter(|_| progress.phase == Phase::Waiting) {
                self.index.insert((due, id.clone()));
            }
            if progress.phase != Phase::Invalid {
                self.accepted += 1;
            }
            self.schedules.insert(id, progress);
        }
    }

    /// Opens the stored state. When the table is empty and `previous` (the
    /// state a rebuild replaces) is given, its progress seeds the schedules
    /// the rebuild reads again. A schedule whose zone or zone database
    /// changed gets its next time computed again.
    pub(crate) async fn open<S: ModelState + ?Sized>(
        store: &S,
        engine: &Engine,
        previous: Option<&Mutex<State>>,
    ) -> Result<Self> {
        let mut state = Self {
            effective: get_value::<OutputMeta, _>(store, META, OUTPUT_META)
                .await?
                .unwrap_or_default()
                .effective,
            ..Self::default()
        };
        let version = recurrence::database_version();
        for (id, mut record) in get_values::<Record, _>(store, SCHEDULES).await? {
            if let Some(definition) = &record.definition {
                let zone_name = definition.zone_name(engine.default_zone()).to_owned();
                if record.zone.as_deref() != Some(zone_name.as_str()) || record.tzdb != version {
                    let published = status_properties(&id, &record)?;
                    let zone = recurrence::zone(&zone_name)?;
                    if record.state == Phase::Waiting {
                        record.next = definition.first_after(
                            &zone,
                            record.since,
                            record.last_scheduled_for,
                        )?;
                        record.due = record
                            .next
                            .map(|next| delay(&id, next, definition.jitter_ms))
                            .transpose()?;
                        if record.next.is_none() {
                            record.state = Phase::Retired;
                        }
                    }
                    record.zone = Some(zone_name);
                    record.tzdb = version.to_owned();
                    record.restate |= engine.config.publish_status
                        && status_properties(&id, &record)? != published;
                    set_value(store, SCHEDULES, &id, &record).await?;
                }
            }
            let id: Arc<str> = Arc::from(id.as_str());
            let progress = Progress::of(&record, engine);
            state.set(id.clone(), Some(progress));
            if record.restate {
                state.restating.insert(id);
            }
        }
        if state.schedules.is_empty() {
            if let Some(previous) = previous {
                state.seeds = previous.lock_checked("scheduler state")?.schedules.clone();
            }
        }
        Ok(state)
    }
}

fn lock(state: &Mutex<State>) -> Result<std::sync::MutexGuard<'_, State>> {
    Ok(state.lock_checked("scheduler state")?)
}

/// `nominal` delayed by the schedule's jitter.
fn delay(id: &str, nominal: u64, jitter: u64) -> Result<u64> {
    nominal
        .checked_add(schedule::jitter(id, nominal, jitter))
        .context("due time is out of range")
}

/// A fire's element ID: `{scheduleId}@{scheduledFor}`.
pub(crate) fn fire_id(id: &str, scheduled_for: u64) -> Result<String> {
    Ok(format!("{id}@{}", recurrence::format_utc(scheduled_for)?))
}

/// Splits a fire's element ID into its schedule ID and nominal time.
pub(crate) fn parse_fire_id(id: &str) -> Option<(&str, u64)> {
    let (schedule, time) = id.rsplit_once('@')?;
    let time = chrono::DateTime::parse_from_rfc3339(time).ok()?;
    Some((schedule, u64::try_from(time.timestamp_millis()).ok()?))
}

fn zoned(ms: u64, zone: &jiff::tz::TimeZone) -> Result<ElementValue> {
    Ok(ElementValue::ZonedDateTime(recurrence::date_time(
        ms,
        recurrence::offset_seconds(zone, ms)?,
    )?))
}

fn utc(ms: Option<u64>) -> Result<ElementValue> {
    Ok(match ms {
        Some(ms) => ElementValue::ZonedDateTime(recurrence::date_time(ms, 0)?),
        None => ElementValue::Null,
    })
}

fn integer(value: u64) -> Result<ElementValue> {
    Ok(ElementValue::Integer(i64::try_from(value)?))
}

/// The status row's properties.
fn status_properties(id: &str, record: &Record) -> Result<ElementPropertyMap> {
    let zone = record.zone.as_deref().map(recurrence::zone).transpose()?;
    let mut properties = ElementPropertyMap::new();
    properties.insert("scheduleId", ElementValue::String(Arc::from(id)));
    properties.insert(
        "state",
        ElementValue::String(Arc::from(record.state.name())),
    );
    properties.insert(
        "timeZone",
        match &record.zone {
            Some(zone) => ElementValue::String(Arc::from(zone.as_str())),
            None => ElementValue::Null,
        },
    );
    properties.insert(
        "nextFireAt",
        match (record.due.filter(|_| record.state == Phase::Waiting), &zone) {
            (Some(due), Some(zone)) => zoned(due, zone)?,
            _ => ElementValue::Null,
        },
    );
    properties.insert("lastScheduledFor", utc(record.last_scheduled_for)?);
    properties.insert("lastFiredAt", utc(record.last_fired_at)?);
    properties.insert("fireCount", integer(record.fire_count)?);
    properties.insert("missedCount", integer(record.missed_count)?);
    properties.insert(
        "error",
        match &record.error {
            Some(error) => ElementValue::String(Arc::from(error.as_str())),
            None => ElementValue::Null,
        },
    );
    Ok(properties)
}

/// One fire.
struct Fire {
    nominal: u64,
    missed: u64,
}

/// What firing one schedule's due times produced.
struct Round {
    fires: Vec<Fire>,
    /// Its next time after the round.
    next: Option<u64>,
    /// Times this round skipped.
    skipped: u64,
    /// Skips after its last fire this round, which the next fire reports.
    pending: u64,
}

/// Decides which of a schedule's times due at `now` fire, oldest first, up
/// to `budget` fires.
///
/// Times are processed in nominal order while their due time (with jitter)
/// is at or before `now`. A time more than `missed_after` late is missed,
/// and the catch-up policy decides which missed times fire: `latest` only
/// the last, `all` the last `max_catch_up`, `none` none. Times that are not
/// missed always fire. A backlog longer than [`ENUMERATION_LIMIT`] is cut to
/// its latest times; the earlier ones count as skipped.
#[allow(clippy::too_many_arguments)]
fn round(
    id: &str,
    definition: &Definition,
    recurrence: Option<&CronPattern>,
    zone: &jiff::tz::TimeZone,
    record: &Record,
    now: u64,
    policy: CatchUp,
    missed_after: u64,
    max_catch_up: usize,
    budget: usize,
) -> Result<Round> {
    let jitter = definition.jitter_ms;
    let mut times = Vec::new();
    let mut cursor = record.next;
    let mut overflow = 0u64;
    while let Some(time) = cursor {
        if delay(id, time, jitter)? > now {
            break;
        }
        times.push(time);
        cursor = definition.next_after(recurrence, zone, time)?;
        if times.len() >= ENUMERATION_LIMIT {
            break;
        }
    }
    if times.len() >= ENUMERATION_LIMIT && cursor.is_some() {
        // A backlog longer than the enumeration: keep its latest times.
        if let (Some(recurrence), Some(last)) = (recurrence, times.last().copied()) {
            let upper = match &definition.timing {
                Timing::Cron {
                    end_at: Some(end), ..
                } => now.min(end.resolve(zone)?),
                _ => now,
            };
            let mut tail = Vec::new();
            let mut probe = upper;
            while let Some(time) = recurrence.last_at_or_before(probe, zone)? {
                if time <= last {
                    break;
                }
                if delay(id, time, jitter)? <= now {
                    tail.push(time);
                }
                if tail.len() >= ENUMERATION_LIMIT || time == 0 {
                    break;
                }
                probe = time - 1;
            }
            if !tail.is_empty() {
                tail.reverse();
                overflow = u64::try_from(times.len())?;
                cursor = match tail.last() {
                    Some(latest) => definition.next_after(Some(recurrence), zone, *latest)?,
                    None => cursor,
                };
                times = tail;
            }
        }
    }
    let missed: Vec<bool> = times
        .iter()
        .map(|time| Ok(now.saturating_sub(delay(id, *time, jitter)?) > missed_after))
        .collect::<Result<_>>()?;
    let missed_positions: Vec<usize> = missed
        .iter()
        .enumerate()
        .filter_map(|(position, missed)| missed.then_some(position))
        .collect();
    let caught_up: HashSet<usize> = match policy {
        CatchUp::Latest => missed_positions.last().copied().into_iter().collect(),
        CatchUp::All => missed_positions
            .iter()
            .rev()
            .take(max_catch_up)
            .copied()
            .collect(),
        CatchUp::None => HashSet::new(),
    };
    let mut fires = Vec::new();
    let mut pending = record.skipped.saturating_add(overflow);
    let mut skipped = overflow;
    let mut next = cursor;
    for (position, (time, missed)) in times.iter().zip(&missed).enumerate() {
        if !missed || caught_up.contains(&position) {
            if fires.len() == budget {
                next = Some(*time);
                break;
            }
            fires.push(Fire {
                nominal: *time,
                missed: pending,
            });
            pending = 0;
        } else {
            pending = pending.saturating_add(1);
            skipped = skipped.saturating_add(1);
        }
    }
    Ok(Round {
        fires,
        next,
        skipped,
        pending,
    })
}

/// A record's progress after `definition` replaces what `prior` knew,
/// effective at `effective`. `full` refuses a schedule that is not already
/// valid.
#[allow(clippy::too_many_arguments)]
fn revise(
    id: &str,
    namespace: &str,
    prior: Option<&Progress>,
    read: std::result::Result<Definition, schedule::ScheduleError>,
    engine: &Engine,
    effective: u64,
    full: bool,
) -> Result<Record> {
    let invalid = |error: String| Record {
        namespace: namespace.to_owned(),
        definition: None,
        error: Some(error),
        zone: None,
        tzdb: recurrence::database_version().to_owned(),
        since: prior.map_or(effective, |prior| prior.since),
        next: None,
        due: None,
        last_scheduled_for: prior.and_then(|prior| prior.last_scheduled_for),
        last_fired_at: prior.and_then(|prior| prior.last_fired_at),
        fire_count: prior.map_or(0, |prior| prior.fire_count),
        missed_count: prior.map_or(0, |prior| prior.missed_count),
        skipped: prior.map_or(0, |prior| prior.skipped),
        state: Phase::Invalid,
        restate: false,
    };
    if full && prior.is_none_or(|prior| prior.phase == Phase::Invalid) {
        return Ok(invalid(format!(
            "the scheduler already holds its maximum of {} schedules",
            engine.config.max_schedules
        )));
    }
    let definition = match read {
        Ok(definition) => definition,
        Err(error) => return Ok(invalid(error.to_string())),
    };
    let zone_name = definition.zone_name(engine.default_zone()).to_owned();
    let zone = recurrence::zone(&zone_name)?;
    let timing = definition.timing_hash(&zone_name);
    let changed = prior.is_none_or(|prior| prior.timing != Some(timing));
    let resumed = definition.enabled && prior.is_some_and(|prior| !prior.enabled);
    let since = match prior {
        _ if changed => effective,
        Some(_) if resumed && matches!(definition.timing, Timing::Cron { .. }) => effective,
        Some(prior) => prior.since,
        None => effective,
    };
    if let Err(error) = definition.validate(&zone, since) {
        return Ok(invalid(error.to_string()));
    }
    let last = prior.and_then(|prior| prior.last_scheduled_for);
    let (state, next) = if !definition.enabled {
        (Phase::Disabled, None)
    } else if changed || resumed || prior.is_some_and(|prior| prior.phase == Phase::Invalid) {
        let next = definition.first_after(&zone, since, last)?;
        (
            if next.is_some() {
                Phase::Waiting
            } else {
                Phase::Retired
            },
            next,
        )
    } else {
        match prior {
            Some(prior) if prior.phase == Phase::Waiting => (Phase::Waiting, prior.next),
            Some(prior) => (prior.phase, None),
            None => (Phase::Retired, None),
        }
    };
    let next = next.filter(|_| state == Phase::Waiting);
    Ok(Record {
        namespace: namespace.to_owned(),
        due: next
            .map(|next| delay(id, next, definition.jitter_ms))
            .transpose()?,
        definition: Some(definition),
        error: None,
        zone: Some(zone_name),
        tzdb: recurrence::database_version().to_owned(),
        since,
        next,
        last_scheduled_for: last,
        last_fired_at: prior.and_then(|prior| prior.last_fired_at),
        fire_count: prior.map_or(0, |prior| prior.fire_count),
        missed_count: prior.map_or(0, |prior| prior.missed_count),
        skipped: prior.map_or(0, |prior| prior.skipped),
        state,
        restate: false,
    })
}

/// The output changes one batch of input made, and the effective time of
/// the output.
pub(crate) struct Changes {
    pub(crate) changes: Vec<SourceChange>,
    pub(crate) effective: u64,
}

/// Applies a batch of input changes: schedules are added, changed and
/// deleted; nodes with other labels are ignored.
pub(crate) async fn apply<S: ModelState + ?Sized>(
    store: &S,
    state: &Mutex<State>,
    engine: &Engine,
    changes: &[SourceChange],
    steady: bool,
) -> Result<Changes> {
    let mut time = 0;
    for change in changes {
        let metadata = match change {
            SourceChange::Insert { element }
            | SourceChange::Replace { element }
            | SourceChange::Update { element, .. } => element.metadata(),
            SourceChange::Delete { metadata } => metadata,
            SourceChange::Future { .. } => {
                bail!("the Continuous Scheduler does not accept scheduled notifications")
            }
        };
        time = time.max(metadata.effective_from);
        if matches!(change, SourceChange::Insert { element } | SourceChange::Replace { element }
            if element.metadata().labels.iter().any(|label| **label == *engine.schedule_label)
                && schedule::reserved_id(&element.reference().element_id))
        {
            log::warn!(
                "Ignoring schedule '{}': a schedule ID cannot end in '@' and a UTC time, which fire IDs use",
                metadata.reference.element_id
            );
        }
    }
    let affected =
        apply_inputs_where(store, changes, |element| engine.is_schedule(element)).await?;
    let (mut accepted, seeds, effective) = {
        let state = lock(state)?;
        let seeds: HashMap<Arc<str>, Progress> = affected
            .iter()
            .filter_map(|input| {
                let id: &str = &input.reference.element_id;
                state
                    .seeds
                    .get_key_value(id)
                    .map(|(key, progress)| (key.clone(), progress.clone()))
            })
            .collect();
        (state.accepted, seeds, state.effective.max(time))
    };
    let mut output = Vec::new();
    let mut updates: Vec<(Arc<str>, Option<Progress>)> = Vec::new();
    for input in affected {
        let id: Arc<str> = Arc::from(&*input.reference.element_id);
        let namespace: &str = &input.reference.namespace;
        let stored = get_value::<Record, _>(store, SCHEDULES, &id).await?;
        if stored
            .as_ref()
            .is_some_and(|record| record.namespace != namespace)
        {
            log::warn!(
                "Ignoring schedule '{id}' from '{namespace}': another input already owns that schedule ID"
            );
            continue;
        }
        let prior = match &stored {
            Some(record) => Some(Progress::of(record, engine)),
            None => seeds.get(&id).cloned(),
        };
        let was_accepted = prior
            .as_ref()
            .is_some_and(|prior| prior.phase != Phase::Invalid);
        match input.current {
            None => {
                let Some(record) = stored else {
                    continue;
                };
                store.delete_value(SCHEDULES, &id).await?;
                if engine.config.publish_status {
                    output.push(SourceChange::Delete {
                        metadata: engine.metadata(&id, &engine.status_label, effective),
                    });
                }
                if let Some(last) = record.last_scheduled_for {
                    output.push(SourceChange::Delete {
                        metadata: engine.metadata(
                            &fire_id(&id, last)?,
                            &engine.fire_label,
                            effective,
                        ),
                    });
                }
                if record.state != Phase::Invalid {
                    accepted = accepted.saturating_sub(1);
                }
                updates.push((id, None));
            }
            Some(element) => {
                let full = u64::try_from(accepted)? >= engine.config.max_schedules;
                let record = revise(
                    &id,
                    namespace,
                    prior.as_ref(),
                    schedule::read(&element),
                    engine,
                    input.effective_from,
                    full,
                )?;
                match (was_accepted, record.state != Phase::Invalid) {
                    (false, true) => accepted += 1,
                    (true, false) => accepted = accepted.saturating_sub(1),
                    _ => {}
                }
                if stored.as_ref() != Some(&record) {
                    set_value(store, SCHEDULES, &id, &record).await?;
                }
                if engine.config.publish_status {
                    let properties = status_properties(&id, &record)?;
                    let unchanged = match &stored {
                        Some(stored) => {
                            !stored.restate && status_properties(&id, stored)? == properties
                        }
                        None => false,
                    };
                    if !unchanged {
                        let element = Element::Node {
                            metadata: engine.metadata(&id, &engine.status_label, effective),
                            properties,
                        };
                        output.push(if stored.is_some() {
                            SourceChange::Replace { element }
                        } else {
                            SourceChange::Insert { element }
                        });
                    }
                }
                let progress = Progress::of(&record, engine);
                updates.push((id, Some(progress)));
            }
        }
    }
    if !output.is_empty() {
        set_value(store, META, OUTPUT_META, &OutputMeta { effective }).await?;
    }
    let mut state = lock(state)?;
    for (id, progress) in updates {
        state.seeds.remove(&id);
        state.set(id, progress);
    }
    if steady {
        state.seeds.clear();
    }
    if !output.is_empty() {
        state.effective = effective;
    }
    Ok(Changes {
        changes: output,
        effective,
    })
}

/// Fires the schedules due at `now`, earliest first, up to the configured
/// fires per output. Each fire adds its row and deletes the schedule's
/// previous one; each fired or advanced schedule's status row is replaced.
/// A status a start changed ([`Record::restate`]) is published first, within
/// the same limit of schedules per output.
pub(crate) async fn fire<S: ModelState + ?Sized>(
    store: &S,
    state: &Mutex<State>,
    engine: &Engine,
    now: u64,
) -> Result<Changes> {
    let limit = usize::try_from(engine.config.max_fires_per_output)?;
    let (restate, due, effective) = {
        let state = lock(state)?;
        let due: Vec<Arc<str>> = state
            .index
            .iter()
            .take_while(|(due, _)| *due <= now)
            .take(limit)
            .map(|(_, id)| id.clone())
            .collect();
        // A due schedule publishes its status as it fires.
        let restate: Vec<Arc<str>> = state
            .restating
            .iter()
            .filter(|id| !due.contains(id))
            .take(limit - due.len().min(limit))
            .cloned()
            .collect();
        (restate, due, state.effective.max(now))
    };
    let mut output = Vec::new();
    let mut updates: Vec<(Arc<str>, Option<Progress>)> = Vec::new();
    for id in restate {
        let record = match get_value::<Record, _>(store, SCHEDULES, &id).await? {
            Some(mut record) if record.restate => {
                record.restate = false;
                set_value(store, SCHEDULES, &id, &record).await?;
                output.push(SourceChange::Replace {
                    element: Element::Node {
                        metadata: engine.metadata(&id, &engine.status_label, effective),
                        properties: status_properties(&id, &record)?,
                    },
                });
                record
            }
            Some(record) => record,
            None => {
                updates.push((id, None));
                continue;
            }
        };
        updates.push((id, Some(Progress::of(&record, engine))));
    }
    let mut budget = limit - updates.len();
    for id in due {
        if budget == 0 {
            break;
        }
        let Some(mut record) = get_value::<Record, _>(store, SCHEDULES, &id).await? else {
            updates.push((id, None));
            continue;
        };
        let Some(definition) = record.definition.clone() else {
            updates.push((id.clone(), Some(Progress::of(&record, engine))));
            continue;
        };
        if record.state != Phase::Waiting {
            updates.push((id.clone(), Some(Progress::of(&record, engine))));
            continue;
        }
        let zone_name = record
            .zone
            .clone()
            .unwrap_or_else(|| definition.zone_name(engine.default_zone()).to_owned());
        let zone = recurrence::zone(&zone_name)?;
        let recurrence = definition.recurrence()?;
        let round = round(
            &id,
            &definition,
            recurrence.as_ref(),
            &zone,
            &record,
            now,
            definition.catch_up.unwrap_or(engine.catch_up),
            engine.missed_after,
            usize::try_from(engine.config.max_catch_up)?,
            budget,
        )?;
        budget -= round.fires.len();
        let carried = if round.fires.is_empty() || engine.config.carry.is_empty() {
            Vec::new()
        } else {
            carried(store, engine, &record.namespace, &id).await?
        };
        let mut previous = record.last_scheduled_for;
        for fire in &round.fires {
            if let Some(previous) = previous {
                output.push(SourceChange::Delete {
                    metadata: engine.metadata(
                        &fire_id(&id, previous)?,
                        &engine.fire_label,
                        effective,
                    ),
                });
            }
            output.push(SourceChange::Insert {
                element: fire_row(
                    engine, &id, &zone, &zone_name, fire, now, &carried, effective,
                )?,
            });
            previous = Some(fire.nominal);
        }
        let before = record.clone();
        if let Some(last) = round.fires.last() {
            record.last_scheduled_for = Some(last.nominal);
            record.last_fired_at = Some(now);
        }
        record.fire_count = record
            .fire_count
            .saturating_add(u64::try_from(round.fires.len())?);
        record.missed_count = record.missed_count.saturating_add(round.skipped);
        record.skipped = round.pending;
        record.next = round.next;
        record.due = round
            .next
            .map(|next| delay(&id, next, definition.jitter_ms))
            .transpose()?;
        if record.next.is_none() {
            record.state = Phase::Retired;
        }
        record.restate = false;
        set_value(store, SCHEDULES, &id, &record).await?;
        if engine.config.publish_status
            && (before.restate
                || status_properties(&id, &before)? != status_properties(&id, &record)?)
        {
            output.push(SourceChange::Replace {
                element: Element::Node {
                    metadata: engine.metadata(&id, &engine.status_label, effective),
                    properties: status_properties(&id, &record)?,
                },
            });
        }
        updates.push((id.clone(), Some(Progress::of(&record, engine))));
    }
    if !output.is_empty() {
        set_value(store, META, OUTPUT_META, &OutputMeta { effective }).await?;
    }
    let mut state = lock(state)?;
    state.seeds.clear();
    for (id, progress) in updates {
        state.set(id, progress);
    }
    if !output.is_empty() {
        state.effective = effective;
    }
    Ok(Changes {
        changes: output,
        effective,
    })
}

/// The configured properties of the schedule's retained input image.
async fn carried<S: ModelState + ?Sized>(
    store: &S,
    engine: &Engine,
    namespace: &str,
    id: &str,
) -> Result<Vec<(String, ElementValue)>> {
    let Some(element) = store.input(&ElementReference::new(namespace, id)).await? else {
        return Ok(Vec::new());
    };
    let properties = element.properties();
    Ok(engine
        .config
        .carry
        .iter()
        .filter_map(|name| {
            properties
                .get(name)
                .map(|value| (name.clone(), value.clone()))
        })
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn fire_row(
    engine: &Engine,
    id: &str,
    zone: &jiff::tz::TimeZone,
    zone_name: &str,
    fire: &Fire,
    now: u64,
    carried: &[(String, ElementValue)],
    effective: u64,
) -> Result<Element> {
    let mut properties = ElementPropertyMap::new();
    for (name, value) in carried {
        properties.insert(name, value.clone());
    }
    properties.insert("scheduleId", ElementValue::String(Arc::from(id)));
    properties.insert("scheduledFor", utc(Some(fire.nominal))?);
    properties.insert("scheduledForLocal", zoned(fire.nominal, zone)?);
    properties.insert("timeZone", ElementValue::String(Arc::from(zone_name)));
    properties.insert("firedAt", utc(Some(now))?);
    properties.insert("latenessMs", integer(now.saturating_sub(fire.nominal))?);
    properties.insert("missed", integer(fire.missed)?);
    Ok(Element::Node {
        metadata: engine.metadata(&fire_id(id, fire.nominal)?, &engine.fire_label, effective),
        properties,
    })
}

/// The rows a rebuild installs: `new`, except that rows whose content the
/// rebuild did not change keep their old image. A schedule's latest fire
/// stays when the rebuilt `state` keeps it (a rebuild re-reads schedules, not
/// fires, so it would otherwise delete it), and a status row whose
/// properties are unchanged keeps its old effective time, so a rebuild that
/// changes nothing outputs nothing.
pub(crate) fn rebuilt_rows(old: &Rows, new: &Rows, state: &State, engine: &Engine) -> Result<Rows> {
    let mut rows = new.clone();
    for (identity, row) in old.iter() {
        let element = Element::try_from(GraphChangeCodec::decode_element(row)?)?;
        let labelled = |label: &Arc<str>| {
            element
                .metadata()
                .labels
                .iter()
                .any(|candidate| candidate == label)
        };
        match rows.get(identity) {
            None if labelled(&engine.fire_label)
                && parse_fire_id(&element.reference().element_id)
                    .is_some_and(|(id, at)| state.keeps_fire(id, at)) =>
            {
                rows.insert(identity.clone(), row.clone());
            }
            Some(current) if labelled(&engine.status_label) => {
                let current = Element::try_from(GraphChangeCodec::decode_element(current)?)?;
                if current.properties() == element.properties() {
                    rows.insert(identity.clone(), row.clone());
                }
            }
            _ => {}
        }
    }
    Ok(rows)
}
