// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Schedules in: adding, changing, disabling and deleting them, invalid
//! schedules, the schedule limit, inputs the scheduler ignores, carried
//! properties and status rows.

use super::*;

#[tokio::test]
async fn a_new_timing_fires_its_times_after_the_change_and_never_repeats_a_time() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    h.at(t("2026-12-08T09:00:00Z")).await?;
    // 09:00 has fired, so the new timing's next time is 10:00.
    h.send(vec![replace(
        "s",
        "2026-12-08T09:00:30Z",
        json!({"cron": "0 9,10 * * *"}),
    )])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-08T10:00:00Z")));
    // Changed back after 09:00, it next fires tomorrow.
    h.send(vec![replace(
        "s",
        "2026-12-08T09:30:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-09T09:00:00Z")));
    // Even a change effective before the latest fire never fires that time
    // again (8 December 2026 is a Tuesday).
    h.send(vec![replace(
        "s",
        "2026-12-08T08:30:00Z",
        json!({"cron": "0 9 * * 1-5"}),
    )])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-09T09:00:00Z")));
    // A change to another property keeps the next fire.
    let changes = h
        .send(vec![replace(
            "s",
            "2026-12-08T11:00:00Z",
            json!({"cron": "0 9 * * 1-5", "catchUp": "none", "note": "kept"}),
        )])
        .await?;
    assert!(changes.is_empty());
    assert_eq!(h.next_due(), Some(t("2026-12-09T09:00:00Z")));
    Ok(())
}

#[tokio::test]
async fn a_disabled_schedule_fires_nothing_and_resumes_after_it_is_enabled() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "*/10 * * * *"}),
    )])
    .await?;
    let changes = h
        .send(vec![replace(
            "s",
            "2026-12-08T08:05:00Z",
            json!({"cron": "*/10 * * * *", "enabled": false}),
        )])
        .await?;
    assert_eq!(summary(&changes), ["~ScheduleStatus s"]);
    assert_eq!(text(&h.status("s"), "state"), "disabled");
    assert_eq!(time(&h.status("s"), "nextFireAt"), None);
    assert_eq!(h.next_due(), None);
    assert!(h.at(t("2026-12-08T08:30:00Z")).await?.is_empty());
    // Enabled again, a recurring schedule resumes after the change: the
    // times while it was disabled neither fire nor count as missed.
    h.send(vec![replace(
        "s",
        "2026-12-08T08:31:00Z",
        json!({"cron": "*/10 * * * *"}),
    )])
    .await?;
    assert_eq!(text(&h.status("s"), "state"), "waiting");
    assert_eq!(h.next_due(), Some(t("2026-12-08T08:40:00Z")));
    let changes = h.at(t("2026-12-08T08:40:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire s@2026-12-08T08:40:00Z", "~ScheduleStatus s"]
    );
    assert_eq!(int(&h.fire("s@2026-12-08T08:40:00Z"), "missed"), 0);
    assert_eq!(int(&h.status("s"), "missedCount"), 0);

    // A one-time time that passed while it was disabled is a missed time
    // once it is enabled.
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "o",
        "2026-12-08T08:00:00Z",
        json!({"at": "2026-12-08T09:00", "enabled": false}),
    )])
    .await?;
    h.send(vec![replace(
        "o",
        "2026-12-08T09:30:00Z",
        json!({"at": "2026-12-08T09:00"}),
    )])
    .await?;
    let changes = h.at(t("2026-12-08T09:30:00Z")).await?;
    assert_eq!(
        summary(&changes),
        ["+Fire o@2026-12-08T09:00:00Z", "~ScheduleStatus o"]
    );
    assert_eq!(
        int(&h.fire("o@2026-12-08T09:00:00Z"), "latenessMs"),
        1_800_000
    );
    Ok(())
}

#[tokio::test]
async fn deleting_a_schedule_deletes_its_fire_and_status() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    h.at(t("2026-12-08T09:00:00Z")).await?;
    let changes = h.send(vec![delete("s", "2026-12-08T09:30:00Z")]).await?;
    assert_eq!(
        summary(&changes),
        ["-ScheduleStatus s", "-Fire s@2026-12-08T09:00:00Z"]
    );
    assert!(h.rows.is_empty());
    assert_eq!(h.next_due(), None);
    assert!(h
        .send(vec![delete("unknown", "2026-12-08T09:31:00Z")])
        .await?
        .is_empty());
    // A node that loses the schedule label is deleted as a schedule.
    h.send(vec![schedule(
        "relabelled",
        "2026-12-08T10:00:00Z",
        json!({"cron": "0 11 * * *"}),
    )])
    .await?;
    let changes = h
        .send(vec![SourceChange::Replace {
            element: node(
                "relabelled",
                "Other",
                "2026-12-08T10:01:00Z",
                json!({"cron": "0 11 * * *"}),
            ),
        }])
        .await?;
    assert_eq!(summary(&changes), ["-ScheduleStatus relabelled"]);
    Ok(())
}

#[tokio::test]
async fn invalid_schedules_get_a_status_with_the_error_and_never_fire() -> Result<()> {
    let mut h = Harness::new(base())?;
    let cases = [
        ("none", json!({}), "exactly one of cron, at and after"),
        (
            "two",
            json!({"cron": "0 9 * * *", "at": "2026-12-08T09:00"}),
            "exactly one of cron, at and after",
        ),
        ("pattern", json!({"cron": "nope"}), "invalid cron pattern"),
        (
            "seconds",
            json!({"cron": "0 0 9 * * *"}),
            "invalid cron pattern",
        ),
        (
            "never",
            json!({"cron": "0 0 30 2 *"}),
            "no time in the ten years",
        ),
        ("at", json!({"at": "tomorrow"}), "not a local date and time"),
        ("after", json!({"after": "soon"}), "after:"),
        (
            "zone",
            json!({"cron": "0 9 * * *", "timeZone": "Mars/Olympus_Mons"}),
            "unknown time zone",
        ),
        (
            "bounds",
            json!({"at": "2026-12-08T09:00", "startAt": "2026-12-01T00:00"}),
            "apply only to cron schedules",
        ),
        (
            "enabled",
            json!({"cron": "0 9 * * *", "enabled": "yes"}),
            "enabled must be a boolean",
        ),
        ("type", json!({"cron": 5}), "cron must be a string"),
        (
            "policy",
            json!({"cron": "0 9 * * *", "catchUp": "sometimes"}),
            "catchUp must be latest, all or none",
        ),
        (
            "jitter",
            json!({"cron": "0 9 * * *", "jitter": "1.5m"}),
            "jitter:",
        ),
    ];
    for (id, properties, error) in cases.clone() {
        h.send(vec![schedule(id, "2026-12-08T08:00:00Z", properties)])
            .await?;
        let status = h.status(id);
        assert_eq!(text(&status, "state"), "invalid", "{id}");
        assert!(
            text(&status, "error").contains(error),
            "{id}: {}",
            text(&status, "error")
        );
        assert_eq!(time(&status, "nextFireAt"), None, "{id}");
        assert_eq!(property(&status, "timeZone"), &ElementValue::Null, "{id}");
    }
    assert_eq!(h.next_due(), None);
    assert!(h.at(t("2030-01-01T00:00:00Z")).await?.is_empty());
    // Fixing a schedule makes it wait for its time.
    let changes = h
        .send(vec![replace(
            "pattern",
            "2026-12-08T09:00:00Z",
            json!({"cron": "0 10 * * *"}),
        )])
        .await?;
    assert_eq!(summary(&changes), ["~ScheduleStatus pattern"]);
    let status = h.status("pattern");
    assert_eq!(text(&status, "state"), "waiting");
    assert_eq!(property(&status, "error"), &ElementValue::Null);
    assert_eq!(h.next_due(), Some(t("2026-12-08T10:00:00Z")));
    Ok(())
}

#[tokio::test]
async fn beyond_max_schedules_new_schedules_are_invalid() -> Result<()> {
    let mut h = Harness::new(with(json!({"maxSchedules": 1})))?;
    h.send(vec![
        schedule("a", "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})),
        schedule("b", "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})),
    ])
    .await?;
    assert_eq!(text(&h.status("a"), "state"), "waiting");
    let b = h.status("b");
    assert_eq!(text(&b, "state"), "invalid");
    assert!(text(&b, "error").contains("maximum of 1 schedules"));
    // Sending it again does not get round the limit.
    h.send(vec![replace(
        "b",
        "2026-12-08T08:01:00Z",
        json!({"cron": "0 10 * * *"}),
    )])
    .await?;
    assert_eq!(text(&h.status("b"), "state"), "invalid");
    // A valid schedule can still change, and room lets the next change in.
    h.send(vec![replace(
        "a",
        "2026-12-08T08:02:00Z",
        json!({"cron": "0 11 * * *"}),
    )])
    .await?;
    assert_eq!(text(&h.status("a"), "state"), "waiting");
    h.send(vec![delete("a", "2026-12-08T08:03:00Z")]).await?;
    h.send(vec![replace(
        "b",
        "2026-12-08T08:04:00Z",
        json!({"cron": "0 10 * * *"}),
    )])
    .await?;
    assert_eq!(text(&h.status("b"), "state"), "waiting");
    Ok(())
}

#[tokio::test]
async fn other_labels_relations_and_reserved_ids_are_ignored() -> Result<()> {
    let mut h = Harness::new(base())?;
    let relation = Element::Relation {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", "r"),
            labels: Arc::from([Arc::from("Schedule")]),
            effective_from: t("2026-12-08T08:00:00Z"),
        },
        in_node: ElementReference::new("source", "a"),
        out_node: ElementReference::new("source", "b"),
        properties: ElementPropertyMap::from(json!({"cron": "0 9 * * *"})),
    };
    let changes = h
        .send(vec![
            SourceChange::Insert {
                element: node(
                    "order",
                    "Order",
                    "2026-12-08T08:00:00Z",
                    json!({"cron": "0 9 * * *"}),
                ),
            },
            SourceChange::Insert { element: relation },
            schedule(
                "s@2026-12-08T09:00:00Z",
                "2026-12-08T08:00:00Z",
                json!({"cron": "0 9 * * *"}),
            ),
        ])
        .await?;
    assert!(changes.is_empty());
    assert_eq!(h.next_due(), None);
    // A configured label replaces `Schedule`.
    let mut h = Harness::new(with(json!({"scheduleLabel": "Timer"})))?;
    let changes = h
        .send(vec![
            schedule("s", "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})),
            SourceChange::Insert {
                element: node(
                    "t",
                    "Timer",
                    "2026-12-08T08:00:00Z",
                    json!({"cron": "0 9 * * *"}),
                ),
            },
        ])
        .await?;
    assert_eq!(summary(&changes), ["+ScheduleStatus t"]);
    Ok(())
}

#[tokio::test]
async fn fires_carry_configured_properties_and_status_rows_are_optional() -> Result<()> {
    let mut h = Harness::new(with(json!({
        "carry": ["owner", "missing"],
        "publishStatus": false,
        "fireLabel": "Tick",
    })))?;
    let changes = h
        .send(vec![schedule(
            "s",
            "2026-12-08T08:00:00Z",
            json!({"cron": "0 9 * * *", "owner": "ops"}),
        )])
        .await?;
    assert!(changes.is_empty());
    let changes = h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(summary(&changes), ["+Tick s@2026-12-08T09:00:00Z"]);
    let fire = h.row("Tick", "s@2026-12-08T09:00:00Z");
    assert_eq!(text(&fire, "owner"), "ops");
    assert!(fire.properties().get("missing").is_none());
    // A carried property follows the schedule without moving its next fire.
    h.send(vec![replace(
        "s",
        "2026-12-08T09:30:00Z",
        json!({"cron": "0 9 * * *", "owner": "dev"}),
    )])
    .await?;
    assert_eq!(h.next_due(), Some(t("2026-12-09T09:00:00Z")));
    h.at(t("2026-12-09T09:00:00Z")).await?;
    assert_eq!(
        text(&h.row("Tick", "s@2026-12-09T09:00:00Z"), "owner"),
        "dev"
    );
    assert!(h.rows("ScheduleStatus").is_empty());
    Ok(())
}

#[tokio::test]
async fn recurring_schedules_respect_start_at_and_end_at() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "bounded",
        "2026-12-01T00:00:00Z",
        json!({
            "cron": "0 9 * * *",
            "startAt": "2026-12-08T09:00",
            "endAt": "2026-12-09T09:00",
        }),
    )])
    .await?;
    // startAt is inclusive.
    assert_eq!(h.next_due(), Some(t("2026-12-08T09:00:00Z")));
    h.at(t("2026-12-08T09:00:00Z")).await?;
    // endAt is inclusive too, and after it the schedule retires.
    h.at(t("2026-12-09T09:00:00Z")).await?;
    let status = h.status("bounded");
    assert_eq!(int(&status, "fireCount"), 2);
    assert_eq!(text(&status, "state"), "retired");
    assert_eq!(h.next_due(), None);
    Ok(())
}

#[tokio::test]
async fn the_public_check_applies_the_scheduler_s_rules() -> Result<()> {
    let mut h = Harness::new(base())?;
    let since = t("2026-12-08T08:00:00Z");
    for (id, properties, field) in [
        ("none", json!({}), None),
        (
            "two",
            json!({"cron": "0 9 * * *", "at": "2026-12-08T09:00"}),
            None,
        ),
        ("pattern", json!({"cron": "nope"}), Some("cron")),
        ("never", json!({"cron": "0 0 30 2 *"}), Some("cron")),
        ("at", json!({"at": "tomorrow"}), Some("at")),
        ("after", json!({"after": "soon"}), Some("after")),
        (
            "zone",
            json!({"cron": "0 9 * * *", "timeZone": "Mars/Olympus_Mons"}),
            Some("timeZone"),
        ),
        (
            "bounds",
            json!({"at": "2026-12-08T09:00", "endAt": "2026-12-09T00:00"}),
            Some("endAt"),
        ),
        (
            "start",
            json!({"cron": "0 9 * * *", "startAt": "soon"}),
            Some("startAt"),
        ),
        (
            "enabled",
            json!({"cron": "0 9 * * *", "enabled": "yes"}),
            Some("enabled"),
        ),
        (
            "policy",
            json!({"cron": "0 9 * * *", "catchUp": "sometimes"}),
            Some("catchUp"),
        ),
        (
            "jitter",
            json!({"cron": "0 9 * * *", "jitter": "1.5m"}),
            Some("jitter"),
        ),
    ] {
        let error =
            crate::validate_schedule(properties.as_object().expect("properties"), "UTC", since)
                .expect_err(id);
        assert_eq!(error.field, field, "{id}");
        // The scheduler marks the same schedule invalid with the same error.
        h.send(vec![schedule(id, "2026-12-08T08:00:00Z", properties)])
            .await?;
        assert_eq!(text(&h.status(id), "error"), error.detail, "{id}");
    }
    for properties in [
        json!({"cron": "0 9 * * 1-5", "timeZone": "America/Los_Angeles"}),
        json!({"at": "2026-12-08T09:00", "catchUp": "none", "jitter": "5m"}),
        json!({"after": "15m", "enabled": false}),
    ] {
        crate::validate_schedule(properties.as_object().expect("properties"), "UTC", since)?;
    }
    // 29 February on a Monday: none in the ten years after December 2026,
    // but one in the ten years after 2035 (in 2044).
    let rare = json!({"cron": "0 0 29 2 +1"});
    let rare = rare.as_object().expect("properties");
    assert_eq!(
        crate::validate_schedule(rare, "UTC", since)
            .expect_err("rare")
            .field,
        Some("cron")
    );
    crate::validate_schedule(rare, "UTC", t("2035-01-01T00:00:00Z"))?;
    Ok(())
}
