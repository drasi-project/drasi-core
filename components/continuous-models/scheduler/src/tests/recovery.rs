// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Recovery: restarts, failed operations, a changed default zone, and
//! rebuilds that re-read the schedules into empty private tables.

use super::*;
use drasi_plugin_sdk::continuous_model;
use drasi_plugin_sdk::types::{interface::FutureElementRef, models::ElementReference};

#[tokio::test]
async fn a_restart_keeps_every_schedule_and_its_progress() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![
        schedule("s", "2026-12-08T08:00:00Z", json!({"cron": "*/10 * * * *"})),
        schedule("o", "2026-12-08T08:00:00Z", json!({"after": "1h"})),
    ])
    .await?;
    h.at(t("2026-12-08T08:10:00Z")).await?;
    h.at(t("2026-12-08T08:20:00Z")).await?;
    h.restart(base()).await?;
    assert_eq!(h.next_due(), Some(t("2026-12-08T08:30:00Z")));
    // Stopped for 40 minutes: 08:30 to 09:00 are missed, and `latest` fires
    // 09:00 only; the `after` time fires late, once.
    let changes = h.at(t("2026-12-08T09:02:00Z")).await?;
    assert_eq!(
        summary(&changes),
        [
            "-Fire s@2026-12-08T08:20:00Z",
            "+Fire s@2026-12-08T09:00:00Z",
            "~ScheduleStatus s",
            "+Fire o@2026-12-08T09:00:00Z",
            "~ScheduleStatus o"
        ]
    );
    assert_eq!(int(&h.fire("s@2026-12-08T09:00:00Z"), "missed"), 3);
    assert_eq!(int(&h.status("s"), "fireCount"), 3);
    Ok(())
}

#[tokio::test]
async fn a_failed_operation_leaves_no_partial_state() -> Result<()> {
    let mut h = Harness::new(base())?;
    let error = h
        .send(vec![
            schedule("a", "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})),
            SourceChange::update(node(
                "b",
                "Schedule",
                "2026-12-08T08:00:00Z",
                json!({"cron": "0 9 * * *"}),
            )),
        ])
        .await
        .expect_err("a patch without a retained image fails the batch");
    assert!(format!("{error:#}").contains("no retained full input image"));
    assert!(h
        .store
        .committed_value(crate::state::SCHEDULES, "a")
        .is_none());
    assert_eq!(h.next_due(), None);
    assert!(h.rows.is_empty());
    // Scheduled notifications are not schedules.
    let error = h
        .send(vec![SourceChange::Future {
            future_ref: FutureElementRef {
                element_ref: ElementReference::new("source", "a"),
                original_time: 1,
                due_time: 2,
                group_signature: 0,
            },
        }])
        .await
        .expect_err("a scheduled notification is refused");
    assert!(format!("{error:#}").contains("scheduled notifications"));
    // The same batch without the bad patch then applies in full.
    let changes = h
        .send(vec![schedule(
            "a",
            "2026-12-08T08:00:00Z",
            json!({"cron": "0 9 * * *"}),
        )])
        .await?;
    assert_eq!(summary(&changes), ["+ScheduleStatus a"]);
    Ok(())
}

#[tokio::test]
async fn a_new_default_zone_applies_from_the_next_start() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![
        schedule("s", "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})),
        schedule(
            "pinned",
            "2026-12-08T08:00:00Z",
            json!({"cron": "0 9 * * *", "timeZone": "UTC"}),
        ),
    ])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:00:00Z")));
    h.restart(with(json!({"defaultTimeZone": "America/New_York"})))
        .await?;
    // The schedule with no zone of its own is computed again in the new
    // default zone, and its status says so at once, before it fires; the
    // one that names its zone keeps its time and its status.
    assert_eq!(h.next_due(), Some(0), "a changed status is due at once");
    // Restarting again before it is published (a crash) still publishes it:
    // the stored record keeps the obligation, not memory.
    h.restart(with(json!({"defaultTimeZone": "America/New_York"})))
        .await?;
    assert_eq!(h.next_due(), Some(0));
    let changes = h.at(t("2026-12-08T08:30:00Z")).await?;
    assert_eq!(summary(&changes), ["~ScheduleStatus s"]);
    let status = h.status("s");
    assert_eq!(text(&status, "timeZone"), "America/New_York");
    assert_eq!(
        time(&status, "nextFireAt").as_deref(),
        Some("2026-12-08T09:00:00-05:00")
    );
    assert_eq!(text(&h.status("pinned"), "timeZone"), "UTC");
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:00:00Z")));
    // A restart after the status was published publishes nothing again.
    h.restart(with(json!({"defaultTimeZone": "America/New_York"})))
        .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:00:00Z")));
    let changes = h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        [
            "+Fire pinned@2026-12-08T09:00:00Z",
            "~ScheduleStatus pinned"
        ]
    );
    assert_eq!(h.next_due(), Some(t("2026-12-08T14:00:00Z")));
    h.at(t("2026-12-08T14:00:00Z")).await?;
    let fire = h.fire("s@2026-12-08T14:00:00Z");
    assert_eq!(text(&fire, "timeZone"), "America/New_York");
    assert_eq!(
        time(&fire, "scheduledForLocal").as_deref(),
        Some("2026-12-08T09:00:00-05:00")
    );
    Ok(())
}

#[tokio::test]
async fn a_rebuild_keeps_each_schedule_s_progress_and_its_latest_fire() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![
        schedule(
            "kept",
            "2026-12-08T08:00:00Z",
            json!({"cron": "*/10 * * * *"}),
        ),
        schedule(
            "changed",
            "2026-12-08T08:00:00Z",
            json!({"at": "2026-12-08T09:00"}),
        ),
        schedule("gone", "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})),
    ])
    .await?;
    h.at(t("2026-12-08T08:10:00Z")).await?;
    h.at(t("2026-12-08T08:20:00Z")).await?;
    let old = h.rows.clone();
    let engine = h.engine();

    // The rebuild's private tables start empty, and it reads the schedules
    // again from a snapshot whose effective times are later than the
    // changes that set them. `gone` was deleted while the input's history
    // was lost, and `changed` got a new time.
    let rebuilt = MemoryState::default();
    let operation = rebuilt.transaction();
    let state = Mutex::new(State::open(&operation, &engine, Some(&h.state)).await?);
    let applied = crate::state::apply(
        &operation,
        &state,
        &engine,
        &[
            schedule(
                "kept",
                "2026-12-08T08:25:00Z",
                json!({"cron": "*/10 * * * *"}),
            ),
            schedule(
                "changed",
                "2026-12-08T08:25:00Z",
                json!({"at": "2026-12-08T10:00"}),
            ),
        ],
        false,
    )
    .await?;
    operation.commit();
    let mut new = Rows::new();
    let snapshot = GraphChangeCodec::encode_changes(
        &applied.changes,
        StreamId::try_new("scheduler/out")?,
        1,
        None,
    )?;
    apply_operations(&mut new, snapshot.changes().operations())?;

    let kept = crate::state::rebuilt_rows(&old, &new, &state.lock().expect("state"), &engine)?;
    let difference =
        continuous_model::difference(&old, &kept, StreamId::try_new("scheduler/out")?, 2)?
            .expect("a difference");
    let mut changes = summary(&GraphChangeCodec::decode_changes(&difference)?);
    changes.sort();
    // `kept` keeps its status and its latest fire unchanged; `changed` has
    // a new next time; `gone` is deleted.
    assert_eq!(changes, ["-ScheduleStatus gone", "~ScheduleStatus changed"]);
    assert!(state
        .lock()
        .expect("state")
        .keeps_fire("kept", t("2026-12-08T08:20:00Z")));
    assert_eq!(
        state.lock().expect("state").next_due(),
        Some(t("2026-12-08T08:30:00Z"))
    );

    // The rebuilt state fires the next time, never one already fired, and
    // replaces the fire it kept.
    let operation = rebuilt.transaction();
    let fired = crate::state::fire(&operation, &state, &engine, t("2026-12-08T08:30:00Z")).await?;
    operation.commit();
    assert_eq!(
        summary(&fired.changes),
        [
            "-Fire kept@2026-12-08T08:20:00Z",
            "+Fire kept@2026-12-08T08:30:00Z",
            "~ScheduleStatus kept"
        ]
    );
    let status = fired
        .changes
        .iter()
        .find_map(|change| match change {
            SourceChange::Replace { element } => Some(element),
            _ => None,
        })
        .expect("status");
    assert_eq!(int(status, "fireCount"), 3);
    Ok(())
}

#[tokio::test]
async fn a_restated_schedule_that_is_due_publishes_its_status_once() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    h.restart(with(json!({"defaultTimeZone": "America/New_York"})))
        .await?;
    // First run after 09:00 in New York: the fire and its status, once.
    let changes = h.at(t("2026-12-08T14:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire s@2026-12-08T14:00:00Z", "~ScheduleStatus s"]
    );
    assert_eq!(text(&h.status("s"), "timeZone"), "America/New_York");
    assert_eq!(h.next_due(), Some(t("2026-12-09T14:00:00Z")));
    Ok(())
}
