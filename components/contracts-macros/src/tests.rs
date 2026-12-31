// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the macros refuse, and what they say. The documentation of `Settings` in the
//! contract has the same refusals as code that does not compile, and two more that only the
//! compiler can say, because a type decides them.

/// The message for settings with these fields.
fn refused(fields: &str) -> String {
    let input = syn::parse_str(&format!("struct Refused {{ {fields} }}")).unwrap();
    crate::settings::expand(&input).unwrap_err().to_string()
}

fn refused_component(kind: &str, item: &str) -> String {
    let kind = syn::parse_str(kind).unwrap();
    let item = syn::parse_str(item).unwrap();
    crate::component::expand(&kind, item)
        .unwrap_err()
        .to_string()
}

#[test]
fn a_mark_that_cannot_be_is_refused() {
    let other_mark = "a field with `skip` is no setting, so it has no other mark";
    for (fields, why) in [
        (
            "#[setting(live, keeps_data)] a: u64",
            "`live` already keeps the data: write one of `live` and `keeps_data`",
        ),
        ("#[setting(skip, live)] a: u64", other_mark),
        ("#[setting(skip, keeps_data)] a: u64", other_mark),
        ("#[setting(skip, secret)] a: Secret", other_mark),
        ("#[setting(skip, default = 7)] a: u64", other_mark),
    ] {
        assert_eq!(refused(fields), why, "{fields}");
    }
}

#[test]
fn two_fields_with_one_written_name_are_refused() {
    let error = refused("every_ms: u64, everyMs: u64");
    assert!(error.contains("`everyMs`"), "{error}");
}

#[test]
fn settings_are_a_struct_with_names() {
    for (input, why) in [
        ("enum Refused { A }", "settings are a struct"),
        ("struct Refused(u64);", "each setting needs a name"),
    ] {
        let input = syn::parse_str(input).unwrap();
        let error = crate::settings::expand(&input).unwrap_err();
        assert_eq!(error.to_string(), why);
    }
}

#[test]
fn a_component_that_cannot_be_is_refused() {
    let state = "impl Reaction for A { fn present_state(&self) {} }";
    let error = refused_component("\"example/a\"", state);
    assert!(error.starts_with("only a Source and a ContinuousModel"));
    let error = refused_component("\"example/a\"", "impl Clone for A {}");
    assert!(error.starts_with("`#[component]` goes on an `impl` of Source"));
    let error = refused_component("\"Example\"", "impl Source for A {}");
    assert!(error.starts_with("the kind is written"));
}
