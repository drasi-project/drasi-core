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

pub const FINDINGS: &[Finding] = &[];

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
