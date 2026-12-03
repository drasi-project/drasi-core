// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::config::webhook::{ElementTemplate, ElementType, OperationType};

fn create_test_route(path: &str, methods: Vec<HttpMethod>) -> WebhookRoute {
    WebhookRoute {
        path: path.to_string(),
        methods,
        auth: None,
        error_behavior: None,
        mappings: vec![WebhookMapping {
            when: None,
            operation: Some(OperationType::Insert),
            operation_from: None,
            operation_map: None,
            element_type: ElementType::Node,
            effective_from: None,
            template: ElementTemplate {
                id: "test".to_string(),
                labels: vec!["Test".to_string()],
                properties: None,
                from: None,
                to: None,
            },
        }],
    }
}

#[test]
fn test_simple_route_matching() {
    let routes = vec![
        create_test_route("/webhooks/github", vec![HttpMethod::Post]),
        create_test_route("/webhooks/shopify", vec![HttpMethod::Post]),
    ];

    let matcher = RouteMatcher::new(&routes);

    let result = matcher.match_route("/webhooks/github", &HttpMethod::Post, &routes);
    assert!(result.is_some());
    assert_eq!(result.unwrap().route.path, "/webhooks/github");

    let result = matcher.match_route("/webhooks/shopify", &HttpMethod::Post, &routes);
    assert!(result.is_some());
    assert_eq!(result.unwrap().route.path, "/webhooks/shopify");

    let result = matcher.match_route("/webhooks/unknown", &HttpMethod::Post, &routes);
    assert!(result.is_none());
}

#[test]
fn test_route_with_path_params() {
    let routes = vec![create_test_route(
        "/users/:user_id/events/:event_id",
        vec![HttpMethod::Post],
    )];

    let matcher = RouteMatcher::new(&routes);

    let result = matcher.match_route("/users/123/events/456", &HttpMethod::Post, &routes);
    assert!(result.is_some());

    let route_match = result.unwrap();
    assert_eq!(
        route_match.path_params.get("user_id"),
        Some(&"123".to_string())
    );
    assert_eq!(
        route_match.path_params.get("event_id"),
        Some(&"456".to_string())
    );
}

#[test]
fn test_route_method_filtering() {
    let routes = vec![create_test_route(
        "/events",
        vec![HttpMethod::Post, HttpMethod::Put],
    )];

    let matcher = RouteMatcher::new(&routes);

    // POST should match
    let result = matcher.match_route("/events", &HttpMethod::Post, &routes);
    assert!(result.is_some());

    // PUT should match
    let result = matcher.match_route("/events", &HttpMethod::Put, &routes);
    assert!(result.is_some());

    // GET should not match
    let result = matcher.match_route("/events", &HttpMethod::Get, &routes);
    assert!(result.is_none());
}

#[test]
fn test_condition_header_equals() {
    let condition = MappingCondition {
        header: Some("X-Event-Type".to_string()),
        field: None,
        equals: Some("push".to_string()),
        contains: None,
        regex: None,
    };

    let mut headers = HashMap::new();
    headers.insert("X-Event-Type".to_string(), "push".to_string());

    let payload = JsonValue::Null;

    assert!(evaluate_condition(Some(&condition), &headers, &payload));

    headers.insert("X-Event-Type".to_string(), "pull".to_string());
    assert!(!evaluate_condition(Some(&condition), &headers, &payload));
}

#[test]
fn test_condition_header_case_insensitive() {
    let condition = MappingCondition {
        header: Some("x-event-type".to_string()),
        field: None,
        equals: Some("push".to_string()),
        contains: None,
        regex: None,
    };

    let mut headers = HashMap::new();
    headers.insert("X-Event-Type".to_string(), "push".to_string());

    let payload = JsonValue::Null;

    assert!(evaluate_condition(Some(&condition), &headers, &payload));
}

#[test]
fn test_condition_field_equals() {
    let condition = MappingCondition {
        header: None,
        field: Some("payload.action".to_string()),
        equals: Some("created".to_string()),
        contains: None,
        regex: None,
    };

    let headers = HashMap::new();
    let payload = serde_json::json!({
        "action": "created"
    });

    assert!(evaluate_condition(Some(&condition), &headers, &payload));

    let payload = serde_json::json!({
        "action": "deleted"
    });
    assert!(!evaluate_condition(Some(&condition), &headers, &payload));
}

#[test]
fn test_condition_contains() {
    let condition = MappingCondition {
        header: Some("User-Agent".to_string()),
        field: None,
        equals: None,
        contains: Some("GitHub".to_string()),
        regex: None,
    };

    let mut headers = HashMap::new();
    headers.insert(
        "User-Agent".to_string(),
        "GitHub-Hookshot/abc123".to_string(),
    );

    let payload = JsonValue::Null;

    assert!(evaluate_condition(Some(&condition), &headers, &payload));

    headers.insert("User-Agent".to_string(), "curl/7.0".to_string());
    assert!(!evaluate_condition(Some(&condition), &headers, &payload));
}

#[test]
fn test_condition_regex() {
    let condition = MappingCondition {
        header: None,
        field: Some("payload.version".to_string()),
        equals: None,
        contains: None,
        regex: Some(r"^v\d+\.\d+\.\d+$".to_string()),
    };

    let headers = HashMap::new();

    let payload = serde_json::json!({
        "version": "v1.2.3"
    });
    assert!(evaluate_condition(Some(&condition), &headers, &payload));

    let payload = serde_json::json!({
        "version": "1.2.3"
    });
    assert!(!evaluate_condition(Some(&condition), &headers, &payload));
}

#[test]
fn test_no_condition_always_matches() {
    let headers = HashMap::new();
    let payload = JsonValue::Null;

    assert!(evaluate_condition(None, &headers, &payload));
}

#[test]
fn test_find_matching_mappings() {
    let mappings = vec![
        WebhookMapping {
            when: Some(MappingCondition {
                header: Some("X-Event".to_string()),
                field: None,
                equals: Some("push".to_string()),
                contains: None,
                regex: None,
            }),
            operation: Some(OperationType::Insert),
            operation_from: None,
            operation_map: None,
            element_type: ElementType::Node,
            effective_from: None,
            template: ElementTemplate {
                id: "push".to_string(),
                labels: vec!["Push".to_string()],
                properties: None,
                from: None,
                to: None,
            },
        },
        WebhookMapping {
            when: Some(MappingCondition {
                header: Some("X-Event".to_string()),
                field: None,
                equals: Some("pull".to_string()),
                contains: None,
                regex: None,
            }),
            operation: Some(OperationType::Insert),
            operation_from: None,
            operation_map: None,
            element_type: ElementType::Node,
            effective_from: None,
            template: ElementTemplate {
                id: "pull".to_string(),
                labels: vec!["Pull".to_string()],
                properties: None,
                from: None,
                to: None,
            },
        },
    ];

    let mut headers = HashMap::new();
    headers.insert("X-Event".to_string(), "push".to_string());
    let payload = JsonValue::Null;

    let matches = find_matching_mappings(&mappings, &headers, &payload);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].template.id, "push");

    headers.insert("X-Event".to_string(), "pull".to_string());
    let matches = find_matching_mappings(&mappings, &headers, &payload);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].template.id, "pull");
}

#[test]
fn test_resolve_json_path() {
    let json = serde_json::json!({
        "user": {
            "name": "John",
            "address": {
                "city": "NYC"
            }
        },
        "items": ["a", "b", "c"]
    });

    assert_eq!(
        resolve_json_path(&json, "user.name"),
        Some(&JsonValue::String("John".to_string()))
    );
    assert_eq!(
        resolve_json_path(&json, "user.address.city"),
        Some(&JsonValue::String("NYC".to_string()))
    );
    assert_eq!(
        resolve_json_path(&json, "items.0"),
        Some(&JsonValue::String("a".to_string()))
    );
    assert_eq!(resolve_json_path(&json, "missing"), None);
}

#[test]
fn test_convert_method() {
    assert_eq!(
        convert_method(&axum::http::Method::GET),
        Some(HttpMethod::Get)
    );
    assert_eq!(
        convert_method(&axum::http::Method::POST),
        Some(HttpMethod::Post)
    );
    assert_eq!(
        convert_method(&axum::http::Method::PUT),
        Some(HttpMethod::Put)
    );
    assert_eq!(
        convert_method(&axum::http::Method::PATCH),
        Some(HttpMethod::Patch)
    );
    assert_eq!(
        convert_method(&axum::http::Method::DELETE),
        Some(HttpMethod::Delete)
    );
    assert_eq!(convert_method(&axum::http::Method::HEAD), None);
}

#[test]
fn poisoned_regex_cache_is_recovered() {
    let cache = REGEX_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let poisoner = std::thread::spawn(|| {
        let _guard = REGEX_CACHE
            .get()
            .expect("initialized cache")
            .write()
            .expect("unpoisoned cache");
        panic!("poison the regex cache");
    });
    assert!(poisoner.join().is_err());
    assert!(cache.is_poisoned());

    let regex = get_cached_regex("^ab+c$").expect("valid pattern");
    assert!(regex.is_match("abbc"));
    assert!(get_cached_regex("^ab+c$").is_some());
}
