// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQL Server command rendering and parameter binding. Routing is the
//! shared rule of every reaction, re-exported as [`routing`].
//!
//! The stored-procedure reaction renders commands with the shared template
//! engine and its parameter-only rule (`drasi-template-common`) and checks
//! them with [`RenderedCommand::checked`].

mod command;
pub use crate::client::{connect, SqlClient};
pub use command::{
    ParameterLimitExceeded, RenderedCommand, MAX_BOUND_PARAMETERS, MAX_RPC_PARAMETERS,
};
/// The shared rule that chooses a command template and checks route keys.
pub use drasi_template_common::routing;

use serde_json::Value;
use tiberius::Query;

/// Bind values in the renderer's `@P1`, `@P2`, ... order.
pub fn bind_parameters<'a>(query: &mut Query<'a>, parameters: &'a [Value]) {
    for param in parameters {
        match param {
            Value::Null => {
                query.bind(None::<&str>);
            }
            Value::Bool(value) => {
                query.bind(*value);
            }
            Value::Number(value) => {
                if let Some(integer) = value.as_i64() {
                    query.bind(integer);
                } else if let Some(unsigned) = value.as_u64() {
                    // SQL BIGINT cannot represent the full unsigned range.
                    query.bind(unsigned.to_string());
                } else if let Some(float) = value.as_f64() {
                    query.bind(float);
                } else {
                    query.bind(value.to_string());
                }
            }
            Value::String(value) => {
                query.bind(value.as_str());
            }
            Value::Array(_) | Value::Object(_) => {
                query.bind(param.to_string());
            }
        }
    }
}
