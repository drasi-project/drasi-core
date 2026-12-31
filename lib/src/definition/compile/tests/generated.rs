// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kinds that the graph generated.

use super::*;

#[test]
fn a_definition_that_names_the_source_of_delayed_work_is_told_to_take_it_out() {
    let error =
        compile_yaml("version: 1\nsources:\n  tick: {kind: drasi.source/query-scheduled}\n")
            .unwrap_err();
    assert_eq!(
        refused_at(&error, "sources.tick.kind"),
        "kind `drasi.source/query-scheduled` is not registered: take the entry out: a query \
         does its delayed work itself"
    );
}
