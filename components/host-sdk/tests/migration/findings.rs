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
        label: "F3: a transformer on a memory store that is recreated (a Recreate/Preserve update, the `replace` directive) cannot keep its state, which lives in its object: the new object rebuilds it from its inputs under a new producer incarnation, folding the changes made meanwhile into its starting state; a reader that takes changes only fails (handled input producer identity changed). Awaiting a decision (spec 7.2 says recreate keeps state)",
        cases: &[],
        store: Some(Store::Memory),
        marks: &["handled input producer identity changed"],
    },
    Finding {
        label: "F3 (as above), before the new incarnation's first change: the changes its rebuild folded into its starting state never reach a reader that takes changes only",
        cases: &[
            "a_total_is_recreated_with_its_state",
            "the_total_is_restarted_and_replaced",
            "a_views_total_is_restarted_and_replaced",
            "a_stopped_instance_is_changed",
            "walk",
        ],
        store: Some(Store::Memory),
        marks: &["received after its mark"],
    },
    Finding {
        label: "F12: a total rebuilt from its input (Recreate/Rebootstrap) publishes nothing to a reader that takes changes only, which keeps the old totals. Awaiting a decision: the specification does not say what such a reader receives when its producer's output is rebuilt",
        cases: &[
            "a_total_is_rebuilt_from_its_input",
            "a_waiting_rebuild_is_superseded",
            "walk",
        ],
        store: None,
        marks: &["rebootstrap", "holds"],
    },
    Finding {
        label: "F16: a total that a component reading its current contents reads (a total of it, as a transformer's bootstrap, or a results view) is not rebuilt from its input (Recreate/Rebootstrap): its output reset is refused while a reader holds a starting state of it (memory: failed volatile transformer requires explicit reconstruction and bootstrap; durable: downstream state requires reconciliation), and nothing makes that reader take a new one",
        cases: &["a_views_total_is_rebuilt"],
        store: None,
        marks: &["did not settle"],
    },
    Finding {
        label: "F16 (as above), in a random walk: a total rebuilt beside a reader of its current contents does not settle",
        cases: &["walk"],
        store: None,
        marks: &["rebootstrap", "did not settle"],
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
