// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Output templates, compiled once at construction by the shared template
//! engine in `drasi-template-common` (strict, unescaped, shared helper set).
//!
//! Routing is the shared rule (`drasi_template_common::routing`), which route
//! validation also uses: the output alias, then the alias's last dotted
//! segment, then `defaultTemplate`; a route that has no template for the
//! operation falls through to the next candidate, and the first that
//! configures it wins, even with an empty body. A render failure is an error
//! for the caller's failure policy, never a silent fallback to the canonical
//! payload, so a receiver never gets a payload shape it did not configure.

use crate::config::{GrpcRoute, GrpcRouting};
use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::{ChangeNotification, ChangeRoute};
use drasi_reaction_common::TemplateSpec;
use drasi_template_common::{change_context, Templates};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

type Spec = TemplateSpec<crate::config::routing::GrpcTemplateExtension>;

/// One operation's compiled body and metadata templates.
struct Compiled {
    /// Body template source; `None` for an empty body template.
    body: Option<String>,
    /// Metadata name (as configured) and template source.
    metadata: Vec<(String, String)>,
}

#[derive(Default)]
struct CompiledRoute {
    added: Option<Compiled>,
    updated: Option<Compiled>,
    deleted: Option<Compiled>,
}

impl CompiledRoute {
    fn for_route(&self, route: ChangeRoute) -> Option<&Compiled> {
        match route {
            ChangeRoute::Added => self.added.as_ref(),
            ChangeRoute::Updated => self.updated.as_ref(),
            ChangeRoute::Deleted => self.deleted.as_ref(),
        }
    }
}

/// The rendered parts of one change. Both are empty when no template applies.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Rendered {
    pub body: Option<Value>,
    pub metadata: BTreeMap<String, String>,
}

pub(crate) struct Renderer {
    templates: Templates,
    routes: HashMap<String, CompiledRoute>,
    default: Option<CompiledRoute>,
}

impl Renderer {
    /// Compiles every template; `None` when nothing would ever render.
    pub(crate) fn new(templates: Option<&GrpcRouting>) -> Result<Option<Self>> {
        let Some(templates) = templates.filter(|templates| templates.has_renderable_templates())
        else {
            return Ok(None);
        };
        let mut engine = Templates::new();
        let mut compile = |query: &GrpcRoute| -> Result<CompiledRoute> {
            let mut one = |spec: &Option<Spec>| -> Result<Option<Compiled>> {
                let Some(spec) = spec else { return Ok(None) };
                let mut register = |template: &str| -> Result<String> {
                    engine.compile(template)?;
                    Ok(template.to_owned())
                };
                let body = if spec.template.trim().is_empty() {
                    None
                } else {
                    Some(register(&spec.template)?)
                };
                let mut metadata = Vec::new();
                for (key, template) in &spec.extension.metadata {
                    metadata.push((key.clone(), register(template)?));
                }
                metadata.sort();
                Ok(Some(Compiled { body, metadata }))
            };
            Ok(CompiledRoute {
                added: one(&query.added)?,
                updated: one(&query.updated)?,
                deleted: one(&query.deleted)?,
            })
        };
        let default = templates
            .default_template
            .as_ref()
            .map(&mut compile)
            .transpose()?;
        let mut routes = HashMap::new();
        for (key, query) in &templates.routes {
            routes.insert(key.clone(), compile(query)?);
        }
        Ok(Some(Self {
            templates: engine,
            routes,
            default,
        }))
    }

    fn resolve(&self, alias: &str, route: ChangeRoute) -> Option<&Compiled> {
        drasi_template_common::routing::select(&self.routes, self.default.as_ref(), alias, |r| {
            r.for_route(route)
        })
    }

    /// Renders the selected templates against the change's standard context
    /// (the canonical change JSON). A body must render valid JSON.
    pub(crate) fn render(&self, notification: &ChangeNotification) -> Result<Rendered> {
        let Some(compiled) = self.resolve(notification.alias(), notification.change().route())
        else {
            return Ok(Rendered::default());
        };
        let context = change_context(notification)?;
        let body = match &compiled.body {
            Some(source) => Some(
                self.templates
                    .render_json(source, &context)
                    .context("body template")?,
            ),
            None => None,
        };
        let mut metadata = BTreeMap::new();
        for (key, source) in &compiled.metadata {
            let value = self
                .templates
                .render(source, &context)
                .with_context(|| format!("metadata template {key} failed to render"))?;
            metadata.insert(key.clone(), value);
        }
        Ok(Rendered { body, metadata })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::{
        ComponentId, InputBinding, OutputEndpoint, PortId, StreamId,
    };

    #[test]
    fn routes_fall_back_per_operation_and_validate_with_the_same_rule() -> Result<()> {
        let config = crate::config::GrpcReactionConfig::parse(serde_json::json!({
            "outputs": {"app.q": {"component": "63d14bfc-2827-577e-aed6-d4e1f755df25", "port": "out"}},
            "outputTemplates": {
                "routes": {
                    "app.q": {"added": {"template": "{\"full\":true}"}},
                    "q": {"updated": {"template": "{\"segment\":true}"}, "deleted": {"template": ""}}
                },
                "defaultTemplate": {
                    "added": {"template": "{\"default\":true}"},
                    "deleted": {"template": "{\"default\":true}"}
                }
            }
        }))?;
        let renderer = Renderer::new(config.output_templates.as_ref())?.context("renderer")?;
        let body = |alias, route| {
            renderer
                .resolve(alias, route)
                .map(|compiled| compiled.body.clone())
        };
        assert_eq!(
            body("app.q", ChangeRoute::Added),
            Some(Some("{\"full\":true}".into()))
        );
        assert_eq!(
            body("app.q", ChangeRoute::Updated),
            Some(Some("{\"segment\":true}".into()))
        );
        // The segment route's empty delete body wins over the default.
        assert_eq!(body("app.q", ChangeRoute::Deleted), Some(None));
        assert_eq!(
            body("other", ChangeRoute::Added),
            Some(Some("{\"default\":true}".into()))
        );
        assert_eq!(body("other", ChangeRoute::Updated), None);

        let outputs = drasi_plugin_sdk::contracts::ReactionOutputs::from_inputs(
            &[InputBinding {
                input_port: PortId::try_new("in")?,
                output: OutputEndpoint::new(
                    ComponentId::try_new("63d14bfc-2827-577e-aed6-d4e1f755df25")?,
                    PortId::try_new("out")?,
                ),
                stream: StreamId::try_new("app.q/out")?,
            }],
            &config.outputs,
        )?;
        config.validate_outputs(&outputs)?;
        let mut deep = config.clone();
        if let Some(templates) = deep.output_templates.as_mut() {
            let route = templates.routes.remove("q").context("route")?;
            templates.routes.insert("x.app.q".into(), route);
        }
        assert!(deep.validate_outputs(&outputs).is_err());
        Ok(())
    }
}
