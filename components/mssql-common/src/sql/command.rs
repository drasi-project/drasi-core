// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A rendered SQL Server command and its parameter limit.
//!
//! Commands are compiled once and rendered by the shared template engine
//! (`drasi-template-common`) under its parameter-only rule, bound as
//! `@P1…@Pn`. [`RenderedCommand::checked`] enforces the SQL Server parameter
//! limit for one command, so a command that the server would refuse fails
//! before any effect, with a clear and permanent error.

use anyhow::Result;
use drasi_template_common::BoundCommand;
use serde_json::Value;

/// SQL Server accepts at most 2 100 parameters in one RPC request. Tiberius
/// sends a parameterized command through `sp_executesql`, whose statement and
/// parameter-declaration arguments use two of them, so one command may bind at
/// most 2 098 values.
pub const MAX_RPC_PARAMETERS: usize = 2_100;
/// The largest number of `{{param …}}` values one rendered command may bind.
pub const MAX_BOUND_PARAMETERS: usize = MAX_RPC_PARAMETERS - 2;

/// A rendered command exceeded [`MAX_BOUND_PARAMETERS`]. Rendering the same
/// change again produces the same count, so this failure is permanent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterLimitExceeded {
    /// Values the command tried to bind.
    pub count: usize,
}

impl std::fmt::Display for ParameterLimitExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the rendered command binds {} parameters; SQL Server accepts at most {} \
             (2 100 per request, two of which carry the statement); split the procedure \
             call or pass a JSON document with {{{{param (json …)}}}}",
            self.count, MAX_BOUND_PARAMETERS
        )
    }
}

impl std::error::Error for ParameterLimitExceeded {}

/// One rendered command: SQL text with `@P1…@Pn` placeholders and its values.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedCommand {
    pub sql: String,
    pub parameters: Vec<Value>,
}

impl RenderedCommand {
    /// A command rendered with `@Pn` placeholders (`Placeholder::AtP`),
    /// refused with [`ParameterLimitExceeded`] when it binds more than
    /// [`MAX_BOUND_PARAMETERS`] values.
    pub fn checked(command: BoundCommand) -> Result<Self> {
        if command.parameters.len() > MAX_BOUND_PARAMETERS {
            return Err(ParameterLimitExceeded {
                count: command.parameters.len(),
            }
            .into());
        }
        Ok(Self {
            sql: command.sql,
            parameters: command.parameters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_template_common::{ParameterTemplate, Placeholder};
    use serde_json::json;

    #[test]
    fn the_parameter_limit_is_enforced_per_command() -> Result<()> {
        let values: Vec<u64> = (0..MAX_BOUND_PARAMETERS as u64 + 1).collect();
        let template = ParameterTemplate::compile(
            "EXEC p {{#each after.values}}{{param this}},{{/each}}",
            Placeholder::AtP,
        )?;
        let error =
            RenderedCommand::checked(template.render(&json!({"after": {"values": values}}))?)
                .expect_err("over the limit");
        assert_eq!(
            error.downcast_ref::<ParameterLimitExceeded>(),
            Some(&ParameterLimitExceeded {
                count: MAX_BOUND_PARAMETERS + 1
            })
        );
        let rendered = RenderedCommand::checked(
            template.render(&json!({"after": {"values": &values[..MAX_BOUND_PARAMETERS]}}))?,
        )?;
        assert_eq!(rendered.parameters.len(), MAX_BOUND_PARAMETERS);
        assert!(rendered.sql.starts_with("EXEC p @P1,@P2,"));
        Ok(())
    }
}
