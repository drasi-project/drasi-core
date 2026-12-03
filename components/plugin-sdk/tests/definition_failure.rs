// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plugin whose definition fails reports why through its exported symbols.

use drasi_plugin_sdk::{__host::transport, abi, PluginDefinition};

drasi_plugin_sdk::export_plugin!(anyhow::Result::<PluginDefinition>::Err(anyhow::anyhow!(
    "factory example declares an invalid configuration"
)));

#[test]
fn a_failed_definition_reports_its_error_from_metadata_and_entry() {
    let mut metadata = std::ptr::null();
    let failure = unsafe { transport::take_status(drasi_plugin_metadata(&mut metadata)) }
        .expect_err("a failed definition exports no metadata");
    assert!(metadata.is_null());
    assert_eq!(failure.code, abi::status::FAILED);
    assert_eq!(
        failure.message,
        "factory example declares an invalid configuration"
    );

    let mut handle = abi::PluginHandle::null();
    let failure = unsafe { transport::take_status(drasi_plugin_entry(&mut handle)) }
        .expect_err("a failed definition has no entry");
    assert_eq!(
        failure.message,
        "factory example declares an invalid configuration"
    );
}
