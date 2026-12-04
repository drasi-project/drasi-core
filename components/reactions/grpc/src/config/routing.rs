// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Template and payload configuration of the gRPC reaction.

use drasi_reaction_common::RouteTemplates;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Output payload mode for the gRPC reaction.
///
/// `canonicalJson` carries the canonical change JSON in every
/// `Change.payload`, beside the typed protobuf fields. `proto` omits that
/// payload unless a body template is configured for the change.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default, utoipa::ToSchema)]
#[schema(as = reaction::grpc::OutputFormat)]
#[serde(rename_all = "camelCase")]
pub enum OutputFormat {
    /// The canonical change JSON in every `Change.payload` (`canonicalJson`).
    #[default]
    CanonicalJson,
    /// Typed protobuf fields only, unless a body template applies (`proto`).
    Proto,
}

/// Per-template gRPC extension fields.
///
/// Metadata entries are rendered through Handlebars with the same standard
/// context as the body template, then merged with top-level request metadata
/// for the outbound RPC. This lets headers vary per output, operation and
/// change while the gRPC service endpoint stays fixed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GrpcTemplateExtension {
    /// Metadata name to Handlebars template.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,
}

/// One route's operation templates with their gRPC metadata templates.
pub type GrpcRoute = RouteTemplates<GrpcTemplateExtension>;

/// Optional Handlebars-based output template configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GrpcRouting {
    /// Default template applied when no per-output route matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<GrpcRoute>,

    /// Per-output overrides keyed by output alias or its last dotted segment.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub routes: HashMap<String, GrpcRoute>,
}

impl GrpcRouting {
    /// Returns `true` if at least one non-empty template string is configured
    /// (either in the default template or any route). Used to avoid
    /// allocating a Handlebars engine when no template would ever render.
    pub fn has_renderable_templates(&self) -> bool {
        fn has_nonempty(qc: &GrpcRoute) -> bool {
            [qc.added.as_ref(), qc.updated.as_ref(), qc.deleted.as_ref()]
                .into_iter()
                .flatten()
                .any(|spec| !spec.template.trim().is_empty() || !spec.extension.metadata.is_empty())
        }
        self.default_template.as_ref().is_some_and(has_nonempty)
            || self.routes.values().any(has_nonempty)
    }
}

#[cfg(test)]
mod behavior_tests {
    use super::*;
    use drasi_reaction_common::TemplateSpec;

    fn qc(template: &str, metadata: HashMap<String, String>) -> GrpcRoute {
        RouteTemplates {
            added: Some(TemplateSpec::with_extension(
                template,
                GrpcTemplateExtension { metadata },
            )),
            updated: None,
            deleted: None,
        }
    }

    #[test]
    fn unknown_output_template_keys_are_refused() {
        assert!(serde_json::from_value::<GrpcRouting>(
            serde_json::json!({"defaultTemplat": {"added": {"template": "{}"}}})
        )
        .is_err());
        assert!(serde_json::from_value::<GrpcRouting>(
            serde_json::json!({"defaultTemplate": {"added": {"template": "{}"}}})
        )
        .is_ok());
    }

    #[test]
    fn has_renderable_templates_is_false_for_empty_or_whitespace() {
        assert!(!GrpcRouting::default().has_renderable_templates());

        let only_whitespace = GrpcRouting {
            default_template: Some(qc("   ", HashMap::new())),
            routes: HashMap::new(),
        };
        assert!(
            !only_whitespace.has_renderable_templates(),
            "a whitespace-only template with no metadata is not renderable"
        );
    }

    #[test]
    fn has_renderable_templates_is_true_for_body_route_or_metadata() {
        let default_body = GrpcRouting {
            default_template: Some(qc(r#"{"id":1}"#, HashMap::new())),
            routes: HashMap::new(),
        };
        assert!(default_body.has_renderable_templates());

        let mut routes = HashMap::new();
        routes.insert("q1".to_string(), qc(r#"{"id":1}"#, HashMap::new()));
        let route_body = GrpcRouting {
            default_template: None,
            routes,
        };
        assert!(route_body.has_renderable_templates());

        // Metadata-only (empty body) still counts as renderable because the
        // extension metadata must be rendered through Handlebars.
        let mut md = HashMap::new();
        md.insert("x-op".to_string(), "{{operation}}".to_string());
        let metadata_only = GrpcRouting {
            default_template: Some(qc("", md)),
            routes: HashMap::new(),
        };
        assert!(metadata_only.has_renderable_templates());
    }

    #[test]
    fn output_format_serializes_camel_case_and_defaults_to_canonical() {
        assert_eq!(OutputFormat::default(), OutputFormat::CanonicalJson);
        assert_eq!(
            serde_json::to_value(OutputFormat::CanonicalJson).unwrap(),
            serde_json::json!("canonicalJson")
        );
        assert_eq!(
            serde_json::to_value(OutputFormat::Proto).unwrap(),
            serde_json::json!("proto")
        );
        let parsed: OutputFormat = serde_json::from_value(serde_json::json!("proto")).unwrap();
        assert_eq!(parsed, OutputFormat::Proto);
    }
}
