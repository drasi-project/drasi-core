// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A library that exports only one plugin table is malformed, never a
//! non-plugin library.

use drasi_plugin_abi::{self as abi, bootstrap_coordination::*};

#[no_mangle]
pub extern "C" fn drasi_plugin_bootstrap_coordination() -> *const PluginBootstrapCoordination {
    static TABLE: PluginBootstrapCoordination = PluginBootstrapCoordination {
        header: abi::Header::new::<PluginBootstrapCoordination>(),
        bootstrap_factory: None,
        create: None,
        create_bootstrap: None,
    };
    &TABLE
}
