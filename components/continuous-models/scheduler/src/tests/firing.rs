// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Firing: times on time, one-time schedules, the catch-up policies at the
//! edge of `missedAfter`, jitter, bursts and daylight saving time.

use super::*;

#[tokio::test]
async fn a_schedule_fires_on_time_and_each_fire_replaces_the_previous() -> Result<()> {
    let mut h = Harness::new(base())?;
    let changes = h
        .send(vec![schedule(
            "s",
            "2026-12-08T08:00:00Z",
            json!({"cron": "0 9 * * *"}),
        )])
        .await?;
    assert_eq!(summary(&changes), ["+ScheduleStatus s"]);
    let status = h.status("s");
    assert_eq!(text(&status, "state"), "waiting");
    assert_eq!(text(&status, "timeZone"), "UTC");
    assert_eq!(
        time(&status, "nextFireAt").as_deref(),
        Some("2026-12-08T09:00:00+00:00")
    );
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:00:00Z")));

    assert!(h.at(t("2026-12-08T08:59:59.999Z")).await?.is_empty());
    let changes = h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire s@2026-12-08T09:00:00Z", "~ScheduleStatus s"]
    );
    let fire = h.fire("s@2026-12-08T09:00:00Z");
    assert_eq!(text(&fire, "scheduleId"), "s");
    assert_eq!(
        time(&fire, "scheduledFor").as_deref(),
        Some("2026-12-08T09:00:00+00:00")
    );
    assert_eq!(
        time(&fire, "scheduledForLocal").as_deref(),
        Some("2026-12-08T09:00:00+00:00")
    );
    assert_eq!(text(&fire, "timeZone"), "UTC");
    assert_eq!(
        time(&fire, "firedAt").as_deref(),
        Some("2026-12-08T09:00:00+00:00")
    );
    assert_eq!(int(&fire, "latenessMs"), 0);
    assert_eq!(int(&fire, "missed"), 0);

    let changes = h.at(t("2026-12-09T09:00:05Z")).await?;
    assert_eq!(
        summary(&changes),
        [
            "-Fire s@2026-12-08T09:00:00Z",
            "+Fire s@2026-12-09T09:00:00Z",
            "~ScheduleStatus s"
        ]
    );
    assert_eq!(int(&h.fire("s@2026-12-09T09:00:00Z"), "latenessMs"), 5_000);
    // The output holds each schedule's latest fire and its status.
    assert_eq!(h.ids("Fire"), ["s@2026-12-09T09:00:00Z"]);
    let status = h.status("s");
    assert_eq!(int(&status, "fireCount"), 2);
    assert_eq!(int(&status, "missedCount"), 0);
    assert_eq!(
        time(&status, "lastScheduledFor").as_deref(),
        Some("2026-12-09T09:00:00+00:00")
    );
    assert_eq!(
        time(&status, "lastFiredAt").as_deref(),
        Some("2026-12-09T09:00:05+00:00")
    );
    assert_eq!(
        time(&status, "nextFireAt").as_deref(),
        Some("2026-12-10T09:00:00+00:00")
    );
    Ok(())
}

#[tokio::test]
async fn a_one_time_schedule_fires_in_its_zone_and_retires() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "at",
        "2026-12-08T16:00:00Z",
        json!({"at": "2026-12-08T09:00", "timeZone": "America/Los_Angeles"}),
    )])
    .await?;
    assert_eq!(
        time(&h.status("at"), "nextFireAt").as_deref(),
        Some("2026-12-08T09:00:00-08:00")
    );
    let changes = h.at(t("2026-12-08T17:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire at@2026-12-08T17:00:00Z", "~ScheduleStatus at"]
    );
    let fire = h.fire("at@2026-12-08T17:00:00Z");
    assert_eq!(
        time(&fire, "scheduledForLocal").as_deref(),
        Some("2026-12-08T09:00:00-08:00")
    );
    assert_eq!(text(&fire, "timeZone"), "America/Los_Angeles");
    let status = h.status("at");
    assert_eq!(text(&status, "state"), "retired");
    assert_eq!(time(&status, "nextFireAt"), None);
    assert_eq!(h.next_due(), None);
    assert!(h.at(t("2026-12-10T00:00:00Z")).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn after_counts_from_the_change_that_set_it() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "a",
        "2026-12-08T09:00:00Z",
        json!({"after": "15m"}),
    )])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:15:00Z")));
    // A change to another property keeps the time.
    let changes = h
        .send(vec![replace(
            "a",
            "2026-12-08T09:10:00Z",
            json!({"after": "15m", "catchUp": "all"}),
        )])
        .await?;
    assert!(changes.is_empty());
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:15:00Z")));
    // A new duration counts from its own change.
    h.send(vec![replace(
        "a",
        "2026-12-08T09:10:00Z",
        json!({"after": "20m"}),
    )])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:30:00Z")));
    let changes = h.at(t("2026-12-08T09:30:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire a@2026-12-08T09:30:00Z", "~ScheduleStatus a"]
    );
    assert_eq!(text(&h.status("a"), "state"), "retired");
    Ok(())
}

/// A `*/10` schedule set at 08:00 and first run at `now`, so the times
/// 08:10 to 09:00 are more than a minute late.
async fn catch_up(configuration: Value, now: &str) -> Result<(Harness, Vec<SourceChange>)> {
    let mut h = Harness::new(configuration)?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "*/10 * * * *"}),
    )])
    .await?;
    let changes = h.at(t(now)).await?;
    Ok((h, changes))
}

#[tokio::test]
async fn latest_fires_only_the_latest_missed_time() -> Result<()> {
    let (h, changes) = catch_up(base(), "2026-12-08T09:05:30Z").await?;
    assert_eq!(
        summary(&changes),
        ["+Fire s@2026-12-08T09:00:00Z", "~ScheduleStatus s"]
    );
    let fire = h.fire("s@2026-12-08T09:00:00Z");
    assert_eq!(int(&fire, "missed"), 5);
    assert_eq!(int(&fire, "latenessMs"), 330_000);
    let status = h.status("s");
    assert_eq!(int(&status, "fireCount"), 1);
    assert_eq!(int(&status, "missedCount"), 5);
    assert_eq!(
        time(&status, "nextFireAt").as_deref(),
        Some("2026-12-08T09:10:00+00:00")
    );
    Ok(())
}

#[tokio::test]
async fn all_fires_each_missed_time_oldest_first_up_to_max_catch_up() -> Result<()> {
    let (h, changes) = catch_up(with(json!({"catchUp": "all"})), "2026-12-08T09:05:30Z").await?;
    assert_eq!(
        summary(&changes),
        [
            "+Fire s@2026-12-08T08:10:00Z",
            "-Fire s@2026-12-08T08:10:00Z",
            "+Fire s@2026-12-08T08:20:00Z",
            "-Fire s@2026-12-08T08:20:00Z",
            "+Fire s@2026-12-08T08:30:00Z",
            "-Fire s@2026-12-08T08:30:00Z",
            "+Fire s@2026-12-08T08:40:00Z",
            "-Fire s@2026-12-08T08:40:00Z",
            "+Fire s@2026-12-08T08:50:00Z",
            "-Fire s@2026-12-08T08:50:00Z",
            "+Fire s@2026-12-08T09:00:00Z",
            "~ScheduleStatus s"
        ]
    );
    assert!(changes.iter().all(|change| match change {
        SourceChange::Insert { element } if label(element) == "Fire" => int(element, "missed") == 0,
        _ => true,
    }));
    assert_eq!(h.ids("Fire"), ["s@2026-12-08T09:00:00Z"]);
    assert_eq!(int(&h.status("s"), "fireCount"), 6);
    assert_eq!(int(&h.status("s"), "missedCount"), 0);

    let (h, changes) = catch_up(
        with(json!({"catchUp": "all", "maxCatchUp": 2})),
        "2026-12-08T09:05:30Z",
    )
    .await?;
    assert_eq!(
        summary(&changes),
        [
            "+Fire s@2026-12-08T08:50:00Z",
            "-Fire s@2026-12-08T08:50:00Z",
            "+Fire s@2026-12-08T09:00:00Z",
            "~ScheduleStatus s"
        ]
    );
    let first = changes
        .iter()
        .find_map(|change| match change {
            SourceChange::Insert { element } => Some(element),
            _ => None,
        })
        .expect("a fire");
    assert_eq!(int(first, "missed"), 4);
    assert_eq!(int(&h.fire("s@2026-12-08T09:00:00Z"), "missed"), 0);
    assert_eq!(int(&h.status("s"), "missedCount"), 4);
    Ok(())
}

#[tokio::test]
async fn none_skips_missed_times_and_the_next_fire_counts_them() -> Result<()> {
    let (mut h, changes) =
        catch_up(with(json!({"catchUp": "none"})), "2026-12-08T09:05:30Z").await?;
    assert_eq!(summary(&changes), ["~ScheduleStatus s"]);
    assert!(h.ids("Fire").is_empty());
    assert_eq!(int(&h.status("s"), "missedCount"), 6);
    assert_eq!(
        time(&h.status("s"), "nextFireAt").as_deref(),
        Some("2026-12-08T09:10:00+00:00")
    );
    let changes = h.at(t("2026-12-08T09:10:10Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire s@2026-12-08T09:10:00Z", "~ScheduleStatus s"]
    );
    assert_eq!(int(&h.fire("s@2026-12-08T09:10:00Z"), "missed"), 6);
    Ok(())
}

#[tokio::test]
async fn a_time_is_missed_only_when_it_is_more_than_missed_after_late() -> Result<()> {
    let mut h = Harness::new(with(json!({"catchUp": "none"})))?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    // Exactly `missedAfter` late is on time.
    let changes = h.at(t("2026-12-08T09:01:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire s@2026-12-08T09:00:00Z", "~ScheduleStatus s"]
    );
    // A millisecond later is missed, and `none` skips it.
    let changes = h.at(t("2026-12-09T09:01:00.001Z")).await?;
    assert_eq!(summary(&changes), ["~ScheduleStatus s"]);
    assert_eq!(int(&h.status("s"), "missedCount"), 1);
    // A schedule's own policy overrides the configured one.
    h.send(vec![replace(
        "s",
        "2026-12-09T10:00:00Z",
        json!({"cron": "0 9 * * *", "catchUp": "latest"}),
    )])
    .await?;
    let changes = h.at(t("2026-12-10T09:30:00Z")).await?;
    assert_eq!(
        summary(&changes),
        [
            "-Fire s@2026-12-08T09:00:00Z",
            "+Fire s@2026-12-10T09:00:00Z",
            "~ScheduleStatus s"
        ]
    );
    // The time skipped on 9 December is reported by the next fire.
    assert_eq!(int(&h.fire("s@2026-12-10T09:00:00Z"), "missed"), 1);
    Ok(())
}

#[tokio::test]
async fn a_one_time_schedule_already_past_is_a_missed_time() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "late",
        "2026-12-08T09:00:00Z",
        json!({"at": "2026-12-08T08:00"}),
    )])
    .await?;
    let changes = h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire late@2026-12-08T08:00:00Z", "~ScheduleStatus late"]
    );
    assert_eq!(
        int(&h.fire("late@2026-12-08T08:00:00Z"), "latenessMs"),
        3_600_000
    );
    assert_eq!(text(&h.status("late"), "state"), "retired");

    let mut h = Harness::new(with(json!({"catchUp": "none"})))?;
    h.send(vec![schedule(
        "late",
        "2026-12-08T09:00:00Z",
        json!({"at": "2026-12-08T08:00"}),
    )])
    .await?;
    let changes = h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(summary(&changes), ["~ScheduleStatus late"]);
    let status = h.status("late");
    assert_eq!(text(&status, "state"), "retired");
    assert_eq!(int(&status, "missedCount"), 1);
    assert_eq!(int(&status, "fireCount"), 0);
    Ok(())
}

#[tokio::test]
async fn jitter_delays_each_fire_by_the_same_offset_after_a_restart() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "j",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *", "jitter": "10m"}),
    )])
    .await?;
    let nominal = t("2026-12-08T09:00:00Z");
    let offset = crate::schedule::jitter("j", nominal, 600_000);
    assert!(offset <= 600_000);
    assert_eq!(h.next_due(), Some(nominal + offset));
    h.restart(base()).await?;
    assert_eq!(h.next_due(), Some(nominal + offset));
    if offset > 0 {
        assert!(h.at(nominal + offset - 1).await?.is_empty());
    }
    let changes = h.at(nominal + offset).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire j@2026-12-08T09:00:00Z", "~ScheduleStatus j"]
    );
    let fire = h.fire("j@2026-12-08T09:00:00Z");
    assert_eq!(int(&fire, "latenessMs"), i64::try_from(offset)?);
    assert_eq!(int(&fire, "missed"), 0);
    // Each time has its own offset, always the same one.
    let tomorrow = t("2026-12-09T09:00:00Z");
    assert_eq!(
        h.next_due(),
        Some(tomorrow + crate::schedule::jitter("j", tomorrow, 600_000))
    );
    Ok(())
}

#[tokio::test]
async fn a_burst_drains_in_outputs_of_max_fires_per_output() -> Result<()> {
    let mut h = Harness::new(with(json!({"maxFiresPerOutput": 10})))?;
    h.send(
        (0..25)
            .map(|index| {
                schedule(
                    &format!("s{index:02}"),
                    "2026-12-08T08:00:00Z",
                    json!({"cron": "0 9 * * *"}),
                )
            })
            .collect(),
    )
    .await?;
    let fires = |changes: &[SourceChange]| {
        changes
            .iter()
            .filter(|change| matches!(change, SourceChange::Insert { element } if label(element) == "Fire"))
            .count()
    };
    for expected in [10, 10, 5, 0] {
        assert_eq!(fires(&h.at(t("2026-12-08T09:00:00Z")).await?), expected);
    }
    assert_eq!(h.ids("Fire").len(), 25);
    // Under `all`, one schedule's backlog is split across outputs too.
    let mut h = Harness::new(with(json!({"maxFiresPerOutput": 4, "catchUp": "all"})))?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "*/10 * * * *"}),
    )])
    .await?;
    let now = t("2026-12-08T09:05:30Z");
    assert_eq!(fires(&h.at(now).await?), 4);
    assert_eq!(fires(&h.at(now).await?), 2);
    assert_eq!(fires(&h.at(now).await?), 0);
    assert_eq!(int(&h.status("s"), "fireCount"), 6);
    assert_eq!(int(&h.status("s"), "missedCount"), 0);
    Ok(())
}

#[tokio::test]
async fn daylight_saving_time_follows_the_cron_rules() -> Result<()> {
    let mut h = Harness::new(with(json!({"defaultTimeZone": "America/Los_Angeles"})))?;
    h.send(vec![
        schedule(
            "fixed",
            "2026-03-07T20:00:00Z",
            json!({"cron": "30 2 * * *"}),
        ),
        schedule(
            "hourly",
            "2026-03-08T08:30:00Z",
            json!({"cron": "0 * * * *"}),
        ),
    ])
    .await?;
    // 01:00 PST.
    let changes = h.at(t("2026-03-08T09:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        [
            "+Fire hourly@2026-03-08T09:00:00Z",
            "~ScheduleStatus hourly"
        ]
    );
    // Clocks go forward at 02:00: the fixed time runs at 03:00 PDT, and the
    // hourly pattern skips 02:00.
    let changes = h.at(t("2026-03-08T10:00:00Z")).await?;
    assert_eq!(
        summary(&changes),
        [
            "+Fire fixed@2026-03-08T10:00:00Z",
            "~ScheduleStatus fixed",
            "-Fire hourly@2026-03-08T09:00:00Z",
            "+Fire hourly@2026-03-08T10:00:00Z",
            "~ScheduleStatus hourly"
        ]
    );
    assert_eq!(
        time(&h.fire("fixed@2026-03-08T10:00:00Z"), "scheduledForLocal").as_deref(),
        Some("2026-03-08T03:00:00-07:00")
    );
    assert_eq!(int(&h.fire("hourly@2026-03-08T10:00:00Z"), "missed"), 0);
    Ok(())
}

#[tokio::test]
async fn output_times_never_go_back() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    h.at(t("2026-12-08T09:00:00Z")).await?;
    // A change effective before the latest output is output at that output's time.
    let changes = h
        .send(vec![replace(
            "s",
            "2026-12-08T07:00:00Z",
            json!({"cron": "0 10 * * *"}),
        )])
        .await?;
    let [SourceChange::Replace { element }] = changes.as_slice() else {
        panic!("one status change: {changes:?}");
    };
    assert_eq!(element.metadata().effective_from, t("2026-12-08T09:00:00Z"));
    // The new timing starts after the change and after the latest fire.
    assert_eq!(h.next_due(), Some(t("2026-12-08T10:00:00Z")));
    // A physical clock that went back still outputs at the latest time.
    h.send(vec![replace(
        "s",
        "2026-12-08T09:30:00Z",
        json!({"at": "2026-12-08T09:20"}),
    )])
    .await?;
    let changes = h.at(t("2026-12-08T09:25:00Z")).await?;
    let fire = changes
        .iter()
        .find_map(|change| match change {
            SourceChange::Insert { element } => Some(element),
            _ => None,
        })
        .expect("a fire");
    assert_eq!(fire.metadata().effective_from, t("2026-12-08T09:30:00Z"));
    assert_eq!(
        time(fire, "firedAt").as_deref(),
        Some("2026-12-08T09:25:00+00:00")
    );
    Ok(())
}
