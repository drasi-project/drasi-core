// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GitHub domain model's data schema: every node label, and every
//! relation with the labels of the nodes it joins
//! (`components/sources/github/DOMAIN-MODEL.md`). Properties are documented
//! there, not listed here.

use crate::ids::label::*;
use drasi_plugin_sdk::types::schema::{NodeSchema, RelationSchema, SourceSchema};

/// The node labels: each object, shared node and event kind.
const NODES: [&str; 24] = [
    REPOSITORY,
    ISSUE,
    PULL_REQUEST,
    ISSUE_COMMENT,
    PULL_REQUEST_REVIEW,
    PULL_REQUEST_REVIEW_COMMENT,
    CHECK_RUN,
    WORKFLOW_RUN,
    RELEASE,
    MILESTONE,
    USER,
    ORGANIZATION,
    COMMIT,
    LABEL,
    GITHUB_EVENT,
    PULL_REQUEST_EVENT,
    ISSUES_EVENT,
    ISSUE_COMMENT_EVENT,
    PULL_REQUEST_REVIEW_EVENT,
    PULL_REQUEST_REVIEW_COMMENT_EVENT,
    WORKFLOW_RUN_EVENT,
    RELEASE_EVENT,
    SUB_ISSUES_EVENT,
    PUSH_EVENT,
];

/// Each relation label, with the labels its start and end nodes have.
const RELATIONS: &[(&str, &[&str], &[&str])] = &[
    (REVIEWS, &[PULL_REQUEST_REVIEW], &[PULL_REQUEST]),
    (CHECKS, &[CHECK_RUN], &[PULL_REQUEST]),
    (
        IN_REPOSITORY,
        &[ISSUE, PULL_REQUEST, WORKFLOW_RUN, RELEASE, COMMIT],
        &[REPOSITORY],
    ),
    (OWNED_BY, &[REPOSITORY], &[ORGANIZATION, USER]),
    (COMMENTS_ON, &[ISSUE_COMMENT], &[ISSUE, PULL_REQUEST]),
    (COMMENTS_ON, &[PULL_REQUEST_REVIEW_COMMENT], &[PULL_REQUEST]),
    (
        IN_REVIEW,
        &[PULL_REQUEST_REVIEW_COMMENT],
        &[PULL_REQUEST_REVIEW],
    ),
    (
        REPLIES_TO,
        &[PULL_REQUEST_REVIEW_COMMENT],
        &[PULL_REQUEST_REVIEW_COMMENT],
    ),
    (CLOSES, &[PULL_REQUEST], &[ISSUE]),
    (SUB_ISSUE_OF, &[ISSUE], &[ISSUE]),
    (
        AUTHORED_BY,
        &[
            ISSUE,
            PULL_REQUEST,
            ISSUE_COMMENT,
            PULL_REQUEST_REVIEW,
            PULL_REQUEST_REVIEW_COMMENT,
            RELEASE,
        ],
        &[USER],
    ),
    (ASSIGNED_TO, &[ISSUE, PULL_REQUEST], &[USER]),
    (REQUESTS_REVIEW_FROM, &[PULL_REQUEST], &[USER]),
    (TRIGGERED_BY, &[WORKFLOW_RUN], &[USER]),
    (HAS_HEAD, &[PULL_REQUEST], &[COMMIT]),
    (RAN_ON, &[CHECK_RUN, WORKFLOW_RUN], &[COMMIT]),
    (TARGETS, &[RELEASE], &[COMMIT]),
    (HAS_LABEL, &[ISSUE, PULL_REQUEST], &[LABEL]),
    (IN_MILESTONE, &[ISSUE, PULL_REQUEST], &[MILESTONE]),
    // What each event is about.
    (ABOUT, &[PULL_REQUEST_EVENT], &[PULL_REQUEST]),
    (ABOUT, &[ISSUES_EVENT, SUB_ISSUES_EVENT], &[ISSUE]),
    (ABOUT, &[ISSUE_COMMENT_EVENT], &[ISSUE_COMMENT]),
    (ABOUT, &[PULL_REQUEST_REVIEW_EVENT], &[PULL_REQUEST_REVIEW]),
    (
        ABOUT,
        &[PULL_REQUEST_REVIEW_COMMENT_EVENT],
        &[PULL_REQUEST_REVIEW_COMMENT],
    ),
    (ABOUT, &[WORKFLOW_RUN_EVENT], &[WORKFLOW_RUN]),
    (ABOUT, &[RELEASE_EVENT], &[RELEASE]),
    (ABOUT, &[PUSH_EVENT], &[COMMIT]),
];

/// The domain model's schema: one entry per node label, and one per
/// relation label and pair of node labels it joins.
pub fn source_schema() -> SourceSchema {
    let mut nodes: Vec<NodeSchema> = Vec::new();
    for label in NODES {
        if !nodes.iter().any(|node| node.label == label) {
            nodes.push(NodeSchema::new(label));
        }
    }
    let mut relations = Vec::new();
    for (label, starts, ends) in RELATIONS {
        for start in *starts {
            for end in *ends {
                let mut relation = RelationSchema::new(*label);
                relation.from = Some((*start).to_owned());
                relation.to = Some((*end).to_owned());
                relations.push(relation);
            }
        }
    }
    SourceSchema { nodes, relations }
}

/// Whether the schema has a node label `label`.
pub fn has_node(schema: &SourceSchema, label: &str) -> bool {
    schema.nodes.iter().any(|node| node.label == label)
}

/// Whether the schema has relation `label` from a node labelled `from` to
/// one labelled `to`.
pub fn has_relation(schema: &SourceSchema, label: &str, from: &str, to: &str) -> bool {
    schema.relations.iter().any(|relation| {
        relation.label == label
            && relation.from.as_deref() == Some(from)
            && relation.to.as_deref() == Some(to)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_label_appears_once_and_each_relation_joins_known_nodes() {
        let schema = source_schema();
        let mut labels: Vec<&str> = schema
            .nodes
            .iter()
            .map(|node| node.label.as_str())
            .collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), schema.nodes.len());
        assert_eq!(schema.nodes.len(), 24);
        for relation in &schema.relations {
            for end in [&relation.from, &relation.to] {
                let end = end.as_deref().expect("both ends are known");
                assert!(has_node(&schema, end), "{} joins {end}", relation.label);
            }
        }
        assert!(has_relation(&schema, CLOSES, PULL_REQUEST, ISSUE));
        assert!(!has_relation(&schema, CLOSES, ISSUE, PULL_REQUEST));
    }
}
