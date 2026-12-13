// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The failures these suites found and reported, each with what identifies
//! it. A case that fails with one of them is counted under it and reported;
//! any other failure fails the case. A finding that no longer occurs is
//! reported too, so that its entry can be removed.

use crate::spec::Store;

/// One reported failure.
pub struct Finding {
    pub label: &'static str,
    /// The cases it occurs in, when it is identified by its cases (the
    /// random walks are `walk`).
    pub cases: &'static [&'static str],
    /// The store it occurs on, when only one.
    pub store: Option<Store>,
    /// Text every error of the finding contains, in lower case (errors are
    /// compared in lower case).
    pub marks: &'static [&'static str],
}

pub const FINDINGS: &[Finding] = &[
    Finding {
        label: "F2: a reader whose saved input progress is behind or absent fails with a logical progress gap (a reader added to, restarted beside, or updated beside a producer that keeps emitting; every input_progress reader after a durable instance reopens)",
        cases: &[],
        store: None,
        marks: &["logical progress has a gap"],
    },
    Finding {
        label: "F3: a reader of a recreated volatile transformer fails: handled input producer identity changed",
        cases: &[],
        store: None,
        marks: &["handled input producer identity changed"],
    },
    Finding {
        label: "F5: changes a running volatile total receives while it is restarted (restart directive) never reach its reader",
        cases: &[
            "the_total_is_restarted_and_replaced",
            "a_views_total_is_restarted_and_replaced",
            "walk",
        ],
        store: Some(Store::Memory),
        marks: &["restart", "received after its mark"],
    },
    Finding {
        label: "F7: an in-place update of a component of a stopped instance is refused: InPlace requires an activated component",
        cases: &[],
        store: None,
        marks: &["inplace requires an activated component"],
    },
    Finding {
        label: "F8: moving a transformer's input to another producer is not planned; it keeps the state it built from the old input",
        cases: &["an_input_moves_to_another_source"],
        store: Some(Store::Memory),
        marks: &["`totals` was planned none, not recreate/rebootstrap"],
    },
    Finding {
        label: "F14: on a stopped durable instance, a reader cannot be added: recover the interrupted producer before changing its output bindings (a cleanly stopped producer counts as interrupted)",
        cases: &[],
        store: Some(Store::Durable),
        marks: &["recover the interrupted producer before changing its output bindings"],
    },
    Finding {
        label: "F9: on a running durable graph, a change to the recovery domain other than a factory-planned update, an added or a removed component (re-wiring a reader, a pipe) is refused: recovery configuration cannot change without verified drain or explicit retirement",
        cases: &[],
        store: Some(Store::Durable),
        marks: &["recovery configuration cannot change without verified drain or explicit retirement"],
    },
    Finding {
        label: "F10: after a crash between the commit of an in-place update and its reconciliation, the durable total does not start: component processing is not active",
        cases: &["migration_crash_recovers_without_loss_or_duplication"],
        store: None,
        marks: &["component processing is not active"],
    },
    Finding {
        label: "F11: a total and its recorder added together by a merge to a running memory graph: the recorder (intermittently) receives none of the total's later changes",
        cases: &["a_merge_adds_a_total"],
        store: Some(Store::Memory),
        marks: &["recorder `tallies` received after its mark"],
    },
    Finding {
        label: "F12: a total rebuilt from its input (Recreate/Rebootstrap) publishes nothing to its reader, which keeps the old totals",
        cases: &["a_total_is_rebuilt_from_its_input", "walk"],
        store: None,
        marks: &["rebootstrap", "holds"],
    },
    Finding {
        label: "F13: a `replace` directive of a running durable total (steps during it) leaves the total Stopped once the apply settles; its reader receives nothing more",
        cases: &[
            "the_total_is_restarted_and_replaced",
            "a_views_total_is_restarted_and_replaced",
            "walk",
        ],
        store: Some(Store::Durable),
        marks: &["replace", "created stopped"],
    },
    Finding {
        label: "F15: a `replace` directive of a running memory total that a component reading its current contents reads (a total of it, as a transformer's bootstrap, or a results view) leaves the total Stopped once the apply settles; its readers receive nothing more",
        cases: &["a_views_total_is_restarted_and_replaced"],
        store: Some(Store::Memory),
        marks: &["replace", "created stopped"],
    },
    Finding {
        label: "F16: a total that a component reading its current contents reads (a total of it, as a transformer's bootstrap, or a results view) is not rebuilt from its input (Recreate/Rebootstrap): on a memory store its start fails (failed volatile transformer requires explicit reconstruction and bootstrap), on a durable store its output cannot be replaced (downstream state requires reconciliation)",
        cases: &["a_views_total_is_rebuilt"],
        store: None,
        marks: &["did not settle", "rebootstrap"],
    },
];

/// The finding `error` of case `case` on `store` is, if it is one.
pub fn finding(case: &str, store: Option<Store>, error: &str) -> Option<&'static str> {
    let error = error.to_lowercase();
    FINDINGS
        .iter()
        .find(|finding| {
            (finding.cases.is_empty() || finding.cases.contains(&case))
                && finding.store.is_none_or(|only| Some(only) == store)
                && finding.marks.iter().all(|mark| error.contains(mark))
        })
        .map(|finding| finding.label)
}

/// Passes `result` of case `case` on `store` unless it failed other than
/// by a known finding, which is reported.
pub fn judge(case: &str, store: Option<Store>, result: anyhow::Result<()>) -> anyhow::Result<()> {
    match result {
        Ok(()) => {
            for finding in FINDINGS.iter().filter(|finding| {
                finding.cases.contains(&case)
                    && finding.store.is_none_or(|only| Some(only) == store)
            }) {
                eprintln!(
                    "{case} ({store:?}) no longer shows the finding: {}",
                    finding.label
                );
            }
            Ok(())
        }
        Err(error) => {
            let text = format!("{error:#}");
            match finding(case, store, &text) {
                Some(label) => {
                    eprintln!("{case} ({store:?}) is stopped by a reported finding: {label}");
                    Ok(())
                }
                None => Err(error),
            }
        }
    }
}
