// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a source or a continuous model keeps in its state.

use drasi_contracts::contract::prelude::*;

use crate::Keep;

/// The map of the last item for each id.
pub(crate) const LAST: &str = "last";
const COUNT: &str = "count";

/// Keeps what `keep` says of a record, and returns the changes to send.
pub(crate) async fn keep(keep: Keep, changes: Changes, state: &mut State) -> Result<Changes> {
    match keep {
        Keep::Nothing => {}
        Keep::Count => {
            let before: u64 = state.get(COUNT).await?.unwrap_or_default();
            let count = before + changes.len() as u64;
            state.put(COUNT, count).await?;
            return Ok(count_of(count).into());
        }
        Keep::Last => {
            let mut last = state.map(LAST);
            for change in &changes {
                match change.item() {
                    Some(item) => last.put(change.id(), item).await?,
                    None => last.remove(change.id()).await?,
                }
            }
        }
    }
    Ok(changes)
}

/// The present state of a component that counts.
pub(crate) async fn count(state: &StateView) -> Result<Option<Change>> {
    Ok(state.get(COUNT).await?.map(count_of))
}

fn count_of(count: u64) -> Change {
    Change::update(Row::new(COUNT).set(COUNT, count))
}
