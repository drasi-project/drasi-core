// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Nominal times in zones with and without daylight saving time, every rule
//! of the daylight saving table, and the special cron fields.

use super::*;

fn ms(text: &str) -> u64 {
    milliseconds(Timestamp::from_str(text).expect("instant")).expect("after 1970")
}

/// The instant of a local time, read the way an `at` reads it.
fn local(zone_name: &str, text: &str) -> u64 {
    Moment::parse(text)
        .expect("local time")
        .resolve(&zone(zone_name).expect("zone"))
        .expect("resolves")
}

fn shown(zone_name: &str, time: u64) -> String {
    let zone = zone(zone_name).expect("zone");
    timestamp(time)
        .expect("instant")
        .to_zoned_datetime(zone)
        .strftime("%Y-%m-%dT%H:%M%:z")
        .to_string()
}

/// The next `count` times of `pattern` in `zone_name` after local time `from`.
fn times(pattern: &str, zone_name: &str, from: &str, count: usize) -> Vec<String> {
    let pattern = CronPattern::parse(pattern).expect("pattern");
    let zone = zone(zone_name).expect("zone");
    let mut after = local(zone_name, from);
    let mut times = Vec::new();
    for _ in 0..count {
        let Some(next) = pattern.next_after(after, &zone).expect("search") else {
            break;
        };
        assert!(next > after, "a time never repeats or goes back");
        times.push(shown(zone_name, next));
        after = next;
    }
    times
}

#[test]
fn the_bundled_database_names_its_release_and_canonical_zones() {
    assert_eq!(database_version(), "2026f");
    let zone = zone("america/los_angeles").expect("case-insensitive lookup");
    assert_eq!(zone_name(&zone).expect("name"), "America/Los_Angeles");
    assert!(super::zone("Mars/Olympus_Mons").is_err());
}

#[test]
fn fixed_time_patterns_run_after_a_gap() {
    // Clocks go forward at 02:00 in Los Angeles, 01:00 in London and 02:00
    // (to 02:30) on Lord Howe Island.
    assert_eq!(
        times("30 2 * * *", "America/Los_Angeles", "2026-03-07T12:00", 2),
        ["2026-03-08T03:00-07:00", "2026-03-09T02:30-07:00"]
    );
    assert_eq!(
        times("30 1 * * *", "Europe/London", "2026-03-28T12:00", 2),
        ["2026-03-29T02:00+01:00", "2026-03-30T01:30+01:00"]
    );
    assert_eq!(
        times("15 2 * * *", "Australia/Lord_Howe", "2026-10-03T12:00", 2),
        ["2026-10-04T02:30+11:00", "2026-10-05T02:15+11:00"]
    );
    // A list is a fixed-time pattern too (FixedTimeRule::NoWildcard).
    assert_eq!(
        times(
            "30 2,14 * * *",
            "America/Los_Angeles",
            "2026-03-07T23:00",
            2
        ),
        ["2026-03-08T03:00-07:00", "2026-03-08T14:30-07:00"]
    );
}

#[test]
fn fixed_time_patterns_run_once_in_a_repeated_hour() {
    // Clocks go back at 02:00 in Los Angeles and London, and at 02:00 (to
    // 01:30) on Lord Howe Island.
    assert_eq!(
        times("30 1 * * *", "America/Los_Angeles", "2026-10-31T12:00", 2),
        ["2026-11-01T01:30-07:00", "2026-11-02T01:30-08:00"]
    );
    assert_eq!(
        times("0 1,13 * * *", "America/Los_Angeles", "2026-10-31T23:00", 3),
        [
            "2026-11-01T01:00-07:00",
            "2026-11-01T13:00-08:00",
            "2026-11-02T01:00-08:00"
        ]
    );
    assert_eq!(
        times("30 1 * * *", "Europe/London", "2026-10-24T12:00", 2),
        ["2026-10-25T01:30+01:00", "2026-10-26T01:30+00:00"]
    );
    assert_eq!(
        times("45 1 * * *", "Australia/Lord_Howe", "2026-04-04T12:00", 2),
        ["2026-04-05T01:45+11:00", "2026-04-06T01:45+10:30"]
    );
}

#[test]
fn interval_patterns_skip_a_gap() {
    assert_eq!(
        times("0 * * * *", "America/Los_Angeles", "2026-03-08T00:30", 3),
        [
            "2026-03-08T01:00-08:00",
            "2026-03-08T03:00-07:00",
            "2026-03-08T04:00-07:00"
        ]
    );
    assert_eq!(
        times("*/15 * * * *", "Australia/Lord_Howe", "2026-10-04T01:50", 2),
        ["2026-10-04T02:30+11:00", "2026-10-04T02:45+11:00"]
    );
    // A step without a wildcard is still an interval pattern.
    assert_eq!(
        times(
            "0 0-23/2 * * *",
            "America/Los_Angeles",
            "2026-03-08T00:30",
            2
        ),
        ["2026-03-08T04:00-07:00", "2026-03-08T06:00-07:00"]
    );
}

#[test]
fn interval_patterns_run_on_both_passes_of_a_repeated_hour() {
    assert_eq!(
        times("*/30 * * * *", "America/Los_Angeles", "2026-11-01T00:45", 5),
        [
            "2026-11-01T01:00-07:00",
            "2026-11-01T01:30-07:00",
            "2026-11-01T01:00-08:00",
            "2026-11-01T01:30-08:00",
            "2026-11-01T02:00-08:00"
        ]
    );
    assert_eq!(
        times("*/15 * * * *", "Australia/Lord_Howe", "2026-04-05T01:20", 5),
        [
            "2026-04-05T01:30+11:00",
            "2026-04-05T01:45+11:00",
            "2026-04-05T01:30+10:30",
            "2026-04-05T01:45+10:30",
            "2026-04-05T02:00+10:30"
        ]
    );
}

#[test]
fn zones_without_daylight_saving_time_keep_their_offset() {
    assert_eq!(
        times("0 9 * * 1-5", "Asia/Kolkata", "2026-12-04T12:00", 2),
        ["2026-12-07T09:00+05:30", "2026-12-08T09:00+05:30"]
    );
    assert_eq!(
        local("Asia/Kolkata", "2026-12-08T09:00"),
        ms("2026-12-08T03:30:00Z")
    );
    assert_eq!(
        times("@hourly", "UTC", "2026-12-08T09:30", 1),
        ["2026-12-08T10:00+00:00"]
    );
}

#[test]
fn special_fields_and_leap_days() {
    // The last day of the month, in a leap year.
    assert_eq!(
        times("0 0 L 2 *", "UTC", "2027-03-01T00:00", 2),
        ["2028-02-29T00:00+00:00", "2029-02-28T00:00+00:00"]
    );
    assert_eq!(
        times("0 12 29 2 *", "UTC", "2026-01-01T00:00", 2),
        ["2028-02-29T12:00+00:00", "2032-02-29T12:00+00:00"]
    );
    // The weekday nearest the 15th: 15 August 2026 is a Saturday.
    assert_eq!(
        times("0 0 15W 8 *", "UTC", "2026-01-01T00:00", 1),
        ["2026-08-14T00:00+00:00"]
    );
    // The second Friday, and the last Friday.
    assert_eq!(
        times("0 0 * * 5#2", "UTC", "2026-12-01T00:00", 1),
        ["2026-12-11T00:00+00:00"]
    );
    assert_eq!(
        times("0 0 * * 5L", "UTC", "2026-12-01T00:00", 1),
        ["2026-12-25T00:00+00:00"]
    );
    // Day of month OR day of week, as in Vixie cron; `+` requires both.
    assert_eq!(
        times("0 0 13 * 5", "UTC", "2026-11-01T00:00", 3),
        [
            "2026-11-06T00:00+00:00",
            "2026-11-13T00:00+00:00",
            "2026-11-20T00:00+00:00"
        ]
    );
    assert_eq!(
        times("0 0 13 * +5", "UTC", "2026-01-01T00:00", 1),
        ["2026-02-13T00:00+00:00"]
    );
    assert_eq!(
        times("0 9 * * MON-FRI", "UTC", "2026-12-11T10:00", 1),
        ["2026-12-14T09:00+00:00"]
    );
}

#[test]
fn patterns_must_have_five_fields_and_a_time() {
    for pattern in ["1 2 3 4 5 6", "* * * *", "0 0 * * L", "61 * * * *", ""] {
        assert!(CronPattern::parse(pattern).is_err(), "{pattern}");
    }
    let never = CronPattern::parse("0 0 30 2 *").expect("parses");
    let zone = zone("UTC").expect("zone");
    assert_eq!(
        never
            .next_after(ms("2026-01-01T00:00:00Z"), &zone)
            .expect("search"),
        None
    );
}

#[test]
fn a_search_never_returns_its_start_or_an_earlier_time() {
    let pattern = CronPattern::parse("0 9 * * *").expect("pattern");
    let zone = zone("UTC").expect("zone");
    let nine = ms("2026-12-08T09:00:00Z");
    assert_eq!(
        pattern.next_after(nine - 1, &zone).expect("search"),
        Some(nine)
    );
    assert_eq!(
        pattern.next_after(nine, &zone).expect("search"),
        Some(ms("2026-12-09T09:00:00Z"))
    );
    assert_eq!(
        pattern.next_after(nine + 500, &zone).expect("search"),
        Some(ms("2026-12-09T09:00:00Z"))
    );
    assert_eq!(
        pattern.last_at_or_before(nine, &zone).expect("search"),
        Some(nine)
    );
    assert_eq!(
        pattern.last_at_or_before(nine - 1, &zone).expect("search"),
        Some(ms("2026-12-07T09:00:00Z"))
    );
}

#[test]
fn local_times_resolve_gaps_to_their_end_and_repeats_to_the_first_pass() {
    assert_eq!(
        shown(
            "America/Los_Angeles",
            local("America/Los_Angeles", "2026-03-08T02:30")
        ),
        "2026-03-08T03:00-07:00"
    );
    assert_eq!(
        shown(
            "America/Los_Angeles",
            local("America/Los_Angeles", "2026-11-01T01:30")
        ),
        "2026-11-01T01:30-07:00"
    );
    assert_eq!(
        shown(
            "Australia/Lord_Howe",
            local("Australia/Lord_Howe", "2026-10-04T02:15")
        ),
        "2026-10-04T02:30+11:00"
    );
    assert_eq!(
        shown(
            "Europe/London",
            local("Europe/London", "2026-03-29T01:30:15")
        ),
        "2026-03-29T02:00+01:00"
    );
    // A gap that ends at midnight still fires, on the next day.
    assert_eq!(
        shown("America/Nuuk", local("America/Nuuk", "2024-03-30T23:30")),
        "2024-03-31T00:00-01:00"
    );
}

#[test]
fn moments_are_local_times_or_instants() {
    assert_eq!(
        Moment::parse("2026-12-08T09:00").expect("local"),
        Moment::Local("2026-12-08T09:00:00".into())
    );
    assert_eq!(
        Moment::parse("2026-12-08T09:00:00-08:00").expect("instant"),
        Moment::Instant(ms("2026-12-08T17:00:00Z"))
    );
    assert_eq!(
        Moment::parse("2026-12-08T17:00:00Z").expect("instant"),
        Moment::Instant(ms("2026-12-08T17:00:00Z"))
    );
    for text in ["tomorrow", "2026-12-08", "09:00", "2026-13-01T00:00"] {
        assert!(Moment::parse(text).is_err(), "{text}");
    }
}

#[test]
fn durations_are_whole_numbers_of_one_unit() {
    for (text, expected) in [
        ("0s", 0),
        ("90s", 90_000),
        ("15m", 900_000),
        ("2h", 7_200_000),
        ("1d", 86_400_000),
    ] {
        assert_eq!(parse_duration(text).expect(text), expected);
    }
    for text in ["", "15", "m", "1.5h", "-1m", "1w", "1 m", "1M"] {
        assert!(parse_duration(text).is_err(), "{text}");
    }
    assert!(parse_duration("99999999999999999999d").is_err());
}

#[test]
fn utc_times_show_milliseconds_only_when_they_have_them() {
    assert_eq!(
        format_utc(ms("2026-12-08T17:00:00Z")).expect("format"),
        "2026-12-08T17:00:00Z"
    );
    assert_eq!(
        format_utc(ms("2026-12-08T17:00:00.5Z")).expect("format"),
        "2026-12-08T17:00:00.500Z"
    );
    let offset = offset_seconds(
        &zone("America/Los_Angeles").expect("zone"),
        ms("2026-12-08T17:00:00Z"),
    )
    .expect("offset");
    assert_eq!(
        date_time(ms("2026-12-08T17:00:00Z"), offset)
            .expect("date time")
            .to_rfc3339(),
        "2026-12-08T09:00:00-08:00"
    );
}
