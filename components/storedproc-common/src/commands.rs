// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The command templates of a stored-procedure reaction, compiled once with the
//! database's placeholder and rendered per operation.

use crate::OperationContext;
use anyhow::{Context, Result};
use drasi_plugin_sdk::log;
use drasi_reaction_common::OperationType;
use drasi_template_common::{BoundCommand, ParameterTemplate, Placeholder, TemplateError};
use std::{collections::HashMap, fmt};

/// A command template that failed to render: deterministic and permanent.
#[derive(Debug)]
pub struct RenderError {
    alias: String,
    operation: OperationType,
    source: TemplateError,
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the {:?} command template for output '{}' failed to render: {}",
            self.operation, self.alias, self.source
        )
    }
}

impl std::error::Error for RenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Every configured, nonempty command template, compiled once and keyed by
/// its source text.
pub struct Commands {
    compiled: HashMap<String, ParameterTemplate>,
}

impl Commands {
    /// Compiles `templates` (each with a description of where it is
    /// configured) under the parameter-only rule. Empty templates are not
    /// compiled: they call nothing.
    pub fn compile<'a>(
        placeholder: Placeholder,
        templates: impl IntoIterator<Item = (String, &'a str)>,
    ) -> Result<Self> {
        let mut compiled = HashMap::new();
        for (location, source) in templates {
            if source.trim().is_empty() || compiled.contains_key(source) {
                continue;
            }
            compiled.insert(
                source.to_owned(),
                ParameterTemplate::compile(source, placeholder)
                    .with_context(|| format!("invalid command template in {location}"))?,
            );
        }
        Ok(Self { compiled })
    }

    /// Whether no template calls anything.
    pub fn is_empty(&self) -> bool {
        self.compiled.is_empty()
    }

    /// Renders the operation's `template` (the configured template its route
    /// selected, if any): `None` when none applies, it is empty or its
    /// condition rendered only whitespace. A failure is a [`RenderError`].
    pub fn render(
        &self,
        template: Option<&str>,
        input: &OperationContext,
    ) -> Result<Option<BoundCommand>> {
        let Some(template) = template.and_then(|source| self.compiled.get(source)) else {
            log::debug!(
                "stored-procedure reaction: no {:?} command configured for output '{}'",
                input.operation,
                input.alias
            );
            return Ok(None);
        };
        let command = template
            .render(&input.context)
            .map_err(|source| RenderError {
                alias: input.alias.clone(),
                operation: input.operation,
                source,
            })?;
        if command.sql.trim().is_empty() {
            log::debug!(
                "stored-procedure reaction: the command condition excluded output '{}'",
                input.alias
            );
            return Ok(None);
        }
        Ok(Some(command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(context: serde_json::Value) -> OperationContext {
        OperationContext {
            alias: "rooms".into(),
            operation: OperationType::Add,
            context,
        }
    }

    #[test]
    fn templates_compile_once_and_render_with_the_placeholder() -> Result<()> {
        let source = "CALL add({{param after.name}}, {{param after.id}})";
        let empty = "  ";
        let commands = Commands::compile(
            Placeholder::Dollar,
            [("a".to_owned(), source), ("b".to_owned(), empty)],
        )?;
        let hostile = "x'); DROP TABLE users; --";
        let rendered = commands
            .render(
                Some(source),
                &input(json!({"after": {"id": 7, "name": hostile}})),
            )?
            .expect("command");
        assert_eq!(rendered.sql, "CALL add($1, $2)");
        assert_eq!(rendered.parameters, [json!(hostile), json!(7)]);
        assert!(commands.render(Some(empty), &input(json!({})))?.is_none());
        assert!(commands.render(None, &input(json!({})))?.is_none());
        let error = Commands::compile(Placeholder::Question, [("routes.x".into(), "{{x}}")])
            .err()
            .expect("plain value refused");
        assert!(format!("{error:#}").contains("routes.x"));
        Ok(())
    }

    #[test]
    fn a_missing_field_is_a_render_error_and_a_condition_may_exclude() -> Result<()> {
        let missing = "CALL x({{param after.missing}})";
        let conditional = "{{#if after.active}}CALL x({{param after.id}}){{/if}}";
        let commands = Commands::compile(
            Placeholder::AtP,
            [("a".into(), missing), ("b".into(), conditional)],
        )?;
        let error = commands
            .render(Some(missing), &input(json!({"after": {}})))
            .expect_err("missing field");
        assert!(error.downcast_ref::<RenderError>().is_some());
        assert!(commands
            .render(
                Some(conditional),
                &input(json!({"after": {"id": 1, "active": false}}))
            )?
            .is_none());
        Ok(())
    }
}
