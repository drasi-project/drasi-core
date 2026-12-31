// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::Incompatibility;

#[test]
fn rules_are_named_as_the_design_names_them() {
    use Capability::*;
    assert_eq!(Rule::of_scope(StableComponentIds), Rule::M1I);
    assert_eq!(Rule::of_scope(Reconstructible), Rule::M1J);
    assert_eq!(Rule::of_scope(Secrets), Rule::M1K);
    assert_eq!(Rule::of_scope(Identity), Rule::M1L);
    assert_eq!(Rule::of_scope(TemporaryStorage), Rule::M1M);
    assert_eq!(Rule::of_scope(ChildInstanceIsolation), Rule::M1N);
    assert_eq!(Rule::M1A.to_string(), "M1.a");
    assert_eq!(Rule::M1N.to_string(), "M1.n");
    assert_eq!(Rule::R7.to_string(), "R7");
    assert_eq!(
        Incompatibility::Resource {
            slot: "delivery".into(),
            required: Capability::Persistence
        }
        .rule(),
        Rule::M1H
    );
}
