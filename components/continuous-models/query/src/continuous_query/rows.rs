// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The rows of the result, which the state of the component holds.

use std::{borrow::Cow, collections::BTreeMap, future::ready};

use drasi_contracts::contract::prelude::*;
use drasi_core::{
    evaluation::{
        context::{QueryPartEvaluationContext as Evaluated, QueryVariables},
        variable_value::VariableValue,
    },
    models::ElementValue,
};
use serde::de::IgnoredAny;

/// The map of the state: each row by its key, as the insert that makes it, with the
/// Source Time of its last change.
const ROWS: &str = "rows";

/// The entry of the state that says how many rows there are. Nothing but the metric `live_results`
/// needs it. An object that counts in memory would be wrong after a step that the store refused.
const LIVE_ROWS: &str = "live_rows";

/// How many rows there are after a step that has stored these changes. It is None when the step
/// leaves that number as it was and `is_known` says that somebody has it already.
pub(super) async fn count(
    changes: &Changes,
    is_known: bool,
    state: &mut State,
) -> Result<Option<u64>> {
    let inserts = changes.iter().filter(|change| change.is_insert()).count();
    let deletes = changes.iter().filter(|change| change.is_delete()).count();
    let more = inserts as i64 - deletes as i64;
    if more == 0 && is_known {
        return Ok(None);
    }
    let before = state.get::<u64>(LIVE_ROWS).await?;
    let now = match before {
        Some(before) => before.saturating_add_signed(more),
        // The first rows of the query, or the rows that an earlier build of it has stored.
        None => {
            let rows = state.map(ROWS).entries::<IgnoredAny>();
            rows.try_fold(0, |rows, _| ready(Ok(rows + 1))).await?
        }
    };
    if before.unwrap_or(0) != now {
        state.put(LIVE_ROWS, now).await?;
    }
    Ok(Some(now))
}

/// Every row, for a reader that starts.
pub(super) fn present(state: &StateView) -> impl Stream<Item = Result<Change>> + Send + 'static {
    state
        .map(ROWS)
        .entries()
        .map_ok(|(_, row): (_, Change)| row)
}

/// The column in which the engine counts what is in a group. A text that could name it is
/// refused, and no reader sees it. The engine has no word for a group that has become empty: it says
/// `default_after` for each item that leaves a group, also when others stay.
pub(super) const MEMBERS: &str = "\0members";

/// The rows that one step changes.
#[derive(Default)]
pub(super) struct ChangedRows {
    /// In the order of the engine: a row that goes is before the one that takes its
    /// place.
    rows: Vec<ChangedRow>,
    /// The place of each row, by its key.
    places: BTreeMap<String, usize>,
}

struct ChangedRow {
    key: String,
    /// The row before the step.
    before: Option<Change>,
    after: Option<Row>,
    time: SourceTime,
}

impl ChangedRows {
    /// Adds what the engine answered to one change with this Source Time.
    pub(super) async fn add(
        &mut self,
        results: Vec<Evaluated>,
        time: SourceTime,
        state: &mut State,
    ) -> Result<()> {
        for result in results {
            let key = format!("{:016x}", result.row_signature());
            let after = match &result {
                Evaluated::Adding { after, .. }
                | Evaluated::Updating { after, .. }
                | Evaluated::Aggregation { after, .. } => match after.get(MEMBERS) {
                    // The last item of the group has gone, and its row goes too.
                    Some(members) if members.as_i64() == Some(0) => None,
                    _ => Some(row(&key, after)?),
                },
                Evaluated::Removing { .. } => None,
                Evaluated::Noop => continue,
            };
            let place = self.places.get(&key).copied();
            if let Some(changed) = place.and_then(|place| self.rows.get_mut(place)) {
                changed.after = after;
                changed.time = time;
            } else {
                let before = state.map(ROWS).get(&key).await?;
                self.places.insert(key.clone(), self.rows.len());
                self.rows.push(ChangedRow {
                    key,
                    before,
                    after,
                    time,
                });
            }
        }
        Ok(())
    }

    /// Stores the rows, and returns the net change of each.
    pub(super) async fn store(self, state: &mut State) -> Result<Changes> {
        let mut changes = Changes::new();
        for changed in self.rows {
            let ChangedRow {
                key,
                before,
                after,
                time,
            } = changed;
            let before = before.as_ref().and_then(Change::item).cloned();
            let after = after.map(Item::from);
            if are_the_same(before.as_ref(), after.as_ref()) {
                continue;
            }
            let mut stored = state.map(ROWS);
            let change = match after {
                Some(row) => {
                    let insert = Change::insert(row.clone()).at(time);
                    stored.put(&key, &insert).await?;
                    match before {
                        Some(before) => Change::update(row).with_before(before).at(time),
                        None => insert,
                    }
                }
                None => {
                    stored.remove(&key).await?;
                    let change = Change::delete(key).at(time);
                    match before {
                        Some(before) => change.with_before(before),
                        None => change,
                    }
                }
            };
            changes.push(change);
        }
        Ok(changes)
    }
}

/// Compares two rows with the same key as the engine does: 10 and 10.0 are the same.
/// The engine gives the least of some integers now as the one and now as the other.
fn are_the_same(before: Option<&Item>, after: Option<&Item>) -> bool {
    let (Some(before), Some(after)) = (before, after) else {
        return before.is_none() && after.is_none();
    };
    let has_the_value = |(name, value): (&str, &Value)| {
        let (before, after): (VariableValue, VariableValue) = (
            value.as_ref().into(),
            after.properties()[name].as_ref().into(),
        );
        before == after && before.eq_for_groupby(&after)
    };
    let mut same = before.properties().iter().map(has_the_value);
    before == after || same.all(|same| same)
}

/// The value as a reader sees it: what the engine does not have yet, such as the
/// answer of `drasi.trueFor` before its time, is null until it is there.
fn known(value: &VariableValue) -> Cow<'_, VariableValue> {
    if !awaits(value) {
        return Cow::Borrowed(value);
    }
    let whole = |value: &VariableValue| known(value).into_owned();
    Cow::Owned(match value {
        VariableValue::List(values) => VariableValue::List(values.iter().map(whole).collect()),
        VariableValue::Object(values) => {
            let values = values.iter();
            VariableValue::Object(values.map(|(name, v)| (name.clone(), whole(v))).collect())
        }
        _ => VariableValue::Null,
    })
}

fn awaits(value: &VariableValue) -> bool {
    match value {
        VariableValue::Awaiting => true,
        VariableValue::List(values) => values.iter().any(awaits),
        VariableValue::Object(values) => values.values().any(awaits),
        _ => false,
    }
}

fn row(key: &str, columns: &QueryVariables) -> Result<Row> {
    let mut row = Row::new(key);
    for (name, value) in columns.iter().filter(|(name, _)| ***name != *MEMBERS) {
        let value: Result<ElementValue, _> = known(value).as_ref().try_into();
        let value = value
            .map_err(|_| Error::permanent(format!("the value of `{name}` cannot be in a row")))?;
        row = row.set(name, value);
    }
    Ok(row)
}
