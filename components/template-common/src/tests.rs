// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;

fn compiled(source: &str) -> Templates {
    let mut templates = Templates::new();
    templates
        .compile(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    templates
}

fn render(source: &str, context: Value) -> Result<String, TemplateError> {
    compiled(source).render(source, &context)
}

#[test]
fn known_helpers_compile_in_every_position_and_unknown_helpers_are_refused() {
    for good in [
        "{{json after}}",
        "{{#if after}}{{after.id}}{{else}}none{{/if}}",
        "{{#each after}}{{@key}}={{this}}{{/each}}",
        "{{lookup after \"id\"}} {{#if (eq operation \"ADD\")}}a{{/if}}",
        "{{operation}} {{{raw_value}}}",
        "{{#with after}}{{len name}}{{/with}}",
    ] {
        Templates::new()
            .compile(good)
            .unwrap_or_else(|error| panic!("{good}: {error}"));
    }
    for bad in [
        "{{missing after}}",
        "{{#missing after}}x{{/missing}}",
        "{{#if (missing after)}}x{{/if}}",
        // A static check sees branches a trial render on `{}` would skip.
        "{{#if after}}{{lowercase after.name}}{{/if}}",
        "{{#if after}}x{{else}}{{upper before}}{{/if}}",
        "{{json (missing after)}}",
        "{{eq a b c=(missing d)}}",
        "{{> partial}}",
        "{{*inline}}",
    ] {
        assert!(
            matches!(
                Templates::new().compile(bad),
                Err(TemplateError::Unsupported(_))
            ),
            "{bad} must be refused as unsupported"
        );
    }
    assert!(matches!(
        Templates::new().compile("{{#if}"),
        Err(TemplateError::Syntax(_))
    ));
}

#[test]
fn reading_a_missing_field_is_a_render_error_but_a_condition_may_test_it() {
    let delete = json!({"operation": "DELETE", "before": {"name": "a"}});
    assert!(matches!(
        render("{\"name\":\"{{after.name}}\"}", delete.clone()),
        Err(TemplateError::Render(_))
    ));
    assert!(matches!(
        render("{{json after}}", delete.clone()),
        Err(TemplateError::Render(_))
    ));
    assert_eq!(
        render(
            "{{#if after}}{{after.name}}{{else}}gone:{{before.name}}{{/if}}",
            delete
        ),
        Ok("gone:a".to_owned())
    );
    // A present null is a value, not a missing field.
    assert_eq!(
        render("{{json after.name}}", json!({"after": {"name": null}})),
        Ok("null".to_owned())
    );
}

#[test]
fn values_are_written_unescaped_and_json_quotes_them() {
    let context = json!({"after": {"name": "O'Brien <a&b> \"q\""}});
    assert_eq!(
        render("{{after.name}}", context.clone()),
        Ok("O'Brien <a&b> \"q\"".to_owned())
    );
    assert_eq!(
        render("{{{after.name}}}", context.clone()),
        Ok("O'Brien <a&b> \"q\"".to_owned())
    );
    assert_eq!(
        render("{\"name\":{{json after.name}}}", context),
        Ok("{\"name\":\"O'Brien <a&b> \\\"q\\\"\"}".to_owned())
    );
}

#[test]
fn json_bodies_must_render_json_and_uncompiled_sources_are_refused() {
    let templates = compiled("{\"id\":{{json after.id}}}");
    assert_eq!(
        templates.render_json("{\"id\":{{json after.id}}}", &json!({"after": {"id": "a"}})),
        Ok(json!({"id": "a"}))
    );
    let templates = compiled("{\"id\":{{after.id}}}");
    assert!(matches!(
        templates.render_json("{\"id\":{{after.id}}}", &json!({"after": {"id": "a"}})),
        Err(TemplateError::InvalidJson(_))
    ));
    assert_eq!(
        templates.render("other", &json!({})),
        Err(TemplateError::NotCompiled)
    );
    // Identical sources share one compiled template; empty is never compiled.
    let mut templates = Templates::new();
    templates.compile("{{a}}").expect("compile");
    templates.compile("{{a}}").expect("compile again");
    templates.compile("").expect("empty");
    assert!(templates.contains("{{a}}") && !templates.contains(""));
}

#[test]
fn parameters_bind_in_order_with_each_dialects_placeholder() {
    let hostile = "x'); DROP TABLE users; --";
    let context = json!({"after": {"id": 7, "name": hostile}});
    let source = "CALL add({{param after.name}}, {{param after.id}}, {{param after.name}})";
    for (placeholder, sql) in [
        (Placeholder::Dollar, "CALL add($1, $2, $3)"),
        (Placeholder::Question, "CALL add(?, ?, ?)"),
        (Placeholder::AtP, "CALL add(@P1, @P2, @P3)"),
    ] {
        let template = ParameterTemplate::compile(source, placeholder).expect("compile");
        let rendered = template.render(&context).expect("render");
        assert_eq!(rendered.sql, sql);
        assert_eq!(
            rendered.parameters,
            [json!(hostile), json!(7), json!(hostile)]
        );
        // The buffer starts empty on every render.
        let again = template
            .render(&json!({"after": {"id": 8, "name": "n"}}))
            .expect("render again");
        assert_eq!(again.parameters, [json!("n"), json!(8), json!("n")]);
    }
}

#[test]
fn parameter_templates_bind_objects_and_sub_expressions_and_fail_on_missing_values() {
    let context = json!({"after": {"id": 1, "tags": ["a"]}});
    let whole = ParameterTemplate::compile("CALL ingest({{param after}})", Placeholder::Dollar)
        .expect("compile");
    assert_eq!(
        whole.render(&context).expect("render").parameters,
        [json!({"id": 1, "tags": ["a"]})]
    );
    let text = ParameterTemplate::compile("EXEC p {{param (json after.tags)}}", Placeholder::AtP)
        .expect("compile");
    let rendered = text.render(&context).expect("render");
    assert_eq!(rendered.sql, "EXEC p @P1");
    assert_eq!(rendered.parameters, [json!("[\"a\"]")]);
    for missing in [
        "CALL p({{param after.missing}})",
        "CALL p({{param (json after.missing)}})",
    ] {
        let template = ParameterTemplate::compile(missing, Placeholder::Question).expect("compile");
        assert!(matches!(
            template.render(&context),
            Err(TemplateError::Render(_))
        ));
    }
    let excluded = ParameterTemplate::compile(
        "{{#if after.active}}CALL x({{param after.id}}){{/if}}",
        Placeholder::Question,
    )
    .expect("compile");
    let rendered = excluded.render(&context).expect("render");
    assert!(rendered.sql.trim().is_empty() && rendered.parameters.is_empty());
    let empty = ParameterTemplate::compile("  ", Placeholder::Dollar).expect("compile");
    assert!(empty.is_empty());
}

#[test]
fn only_bound_parameters_and_control_flow_are_accepted() {
    for safe in [
        "",
        "CALL upsert({{param after.id}}, {{param after.name}})",
        "EXEC dbo.Upsert @Id = {{param after.id}}",
        "{{#if after.active}}CALL on({{param after.id}}){{else}}CALL off({{param after.id}}){{/if}}",
        "{{#each after.tags}}CALL tag({{param this}});{{/each}}",
        "{{! a comment }}CALL p({{param (lookup after \"id\")}})",
        "{{#if (eq operation \"ADD\")}}CALL a({{param after.id}}){{/if}}",
    ] {
        validate_parameter_only(safe).unwrap_or_else(|error| panic!("{safe}: {error}"));
    }
    for unsafe_template in [
        "CALL upsert('{{after.name}}')",
        "CALL upsert({{{after.name}}})",
        "CALL upsert({{& after.name}})",
        "EXEC p '{{json after.name}}'",
        "CALL {{after.procedure}}()",
        "{{> partial}}",
        "{{#custom after}}x{{/custom}}",
        "{{#if after.x}}'{{after.name}}'{{/if}}",
        "{{#each after.rows}}{{{this}}}{{/each}}",
        "CALL p({{param}})",
        "CALL p({{param a b}})",
        "CALL p({{param (missing after)}})",
        "{{#if (missing after)}}CALL p(){{/if}}",
        "{{*inline}}",
    ] {
        assert!(
            matches!(
                validate_parameter_only(unsafe_template),
                Err(TemplateError::Unsupported(_))
            ),
            "{unsafe_template} must be rejected"
        );
        assert!(
            ParameterTemplate::compile(unsafe_template, Placeholder::Dollar).is_err(),
            "{unsafe_template} must not compile"
        );
    }
    assert!(matches!(
        validate_parameter_only("{{#if}"),
        Err(TemplateError::Syntax(_))
    ));
}

/// Renders a fixed corpus; the expected output is pinned so an engine
/// upgrade cannot change what any reaction writes.
fn corpus() -> Vec<(&'static str, Value)> {
    let change = json!({
        "operation": "REPLACE",
        "output": {"alias": "east.orders", "component": "c", "port": "out"},
        "sequence": 18446744073709551615u64,
        "identity": {"namespace": "q", "id": "0a"},
        "before": {"id": 1, "name": "old", "price": 1.5},
        "after": {
            "id": 2, "name": "O'Brien <a&b> \"q\"", "price": 10.0, "ratio": 0.1,
            "big": 1e21, "neg": -3, "flag": true, "none": null, "empty": "",
            "zero": 0, "tags": ["a", "b"], "nested": {"k": [1, {"x": "y"}]},
            "list": [], "obj": {}
        },
        "removedProperties": ["gone"]
    });
    [
        "{{operation}}|{{after.name}}|{{{after.name}}}|{{& after.name}}",
        "{{after.id}} {{after.price}} {{after.ratio}} {{after.big}} {{after.neg}} {{sequence}}",
        "{{after.flag}}|{{after.none}}|{{after.empty}}|{{after.zero}}",
        "{{after.tags}}|{{after.nested}}|{{after.list}}|{{after.obj}}|{{after}}",
        "{{json after}}",
        "{{json after.name}} {{json after.price}} {{json after.big}} {{json sequence}} {{json after.none}}",
        "{{#if after.flag}}t{{else}}f{{/if}}{{#if after.zero}}t{{else}}f{{/if}}{{#if after.empty}}t{{else}}f{{/if}}{{#if after.list}}t{{else}}f{{/if}}{{#if after.obj}}t{{else}}f{{/if}}{{#if after.none}}t{{else}}f{{/if}}",
        "{{#unless before}}none{{else}}some{{/unless}}",
        "{{#each after.tags}}[{{@index}}:{{this}}:{{@first}}:{{@last}}]{{/each}}",
        "{{#each after.nested}}{{@key}}={{json this}};{{/each}}",
        "{{#each after.list}}x{{else}}empty{{/each}}",
        "{{#with after}}{{name}}/{{../operation}}{{/with}}",
        "{{lookup after \"name\"}} {{lookup after.tags 1}} {{lookup output \"alias\"}}",
        "{{eq operation \"REPLACE\"}} {{ne after.id 2}} {{gt after.id 1}} {{gte after.id 2}} {{lt after.id 3}} {{lte after.neg -3}}",
        "{{lt after.price 1}}",
        "{{gt after.name 1}}",
        "{{eq after.id \"2\"}} {{eq after.price 10}} {{eq after.tags after.tags}} {{ne after.none null}}",
        "{{len after.obj}}|{{len after.list}}",
        "{{len after.none}}",
        "{{#each after.obj}}x{{else}}none{{/each}}{{#each before}}{{@key}}:{{this}},{{/each}}",
        "{{#each after.tags}}{{@root.operation}}{{../identity.id}}{{/each}}",
        "{{#if after.missing}}t{{else}}f{{/if}}",
        "{{#each after.missing}}x{{else}}none{{/each}}",
        "{{#with after.missing}}x{{else}}none{{/with}}",
        "{{lookup after \"missing\"}}",
        "{{json (lookup after \"missing\")}}",
        "{{after.tags.length}}",
        "{{after.tags.[5]}}",
        "{{log \"x\"}}done",
        "{{#if after.flag}}{{#each after.tags}}{{#if @first}}{{this}}{{/if}}{{/each}}{{/if}}",
        "{{#each after.nested.k}}{{#if this.x}}{{this.x}}{{else}}{{this}}{{/if}}{{/each}}",
        "{{and after.flag after.id}} {{or after.none after.empty}} {{not after.zero}} {{len after.tags}} {{len after.name}}",
        "{{#if (and (eq operation \"REPLACE\") (gt after.id 1))}}yes{{/if}}",
        "a  {{~after.id~}}  b {{! comment }}{{!-- long }} comment --}}c",
        "{{{{raw}}}}{{after.id}}{{{{/raw}}}}",
        "\\{{after.id}} {{after.nested.k.[1].x}} {{removedProperties.[0]}}",
        "line1\n  {{#if after.flag}}\n  inner\n  {{/if}}\nline2",
    ]
    .into_iter()
    .map(|source| (source, change.clone()))
    .collect()
}

#[test]
fn rendering_output_is_pinned() {
    let rendered: Vec<String> = corpus()
        .into_iter()
        .map(|(source, context)| match render(source, context) {
            Ok(text) => text,
            Err(TemplateError::Render(_)) => "<render error>".to_owned(),
            Err(error) => panic!("{source}: {error}"),
        })
        .collect();
    // Captured with Handlebars 5 and checked unchanged on Handlebars 6, except
    // that the comparison helpers (`gt`, `gte`, `lt`, `lte`) refused a
    // non-integer operand on 5 (a render error) and compare it on 6.
    let expected = [
        "REPLACE|O'Brien <a&b> \"q\"|O'Brien <a&b> \"q\"|O'Brien <a&b> \"q\"",
        "2 10.0 0.1 1e+21 -3 18446744073709551615",
        "true|||0",
        "[a, b]|[object]|[]|[object]|[object]",
        "{\"big\":1e+21,\"empty\":\"\",\"flag\":true,\"id\":2,\"list\":[],\"name\":\"O'Brien <a&b> \\\"q\\\"\",\"neg\":-3,\"nested\":{\"k\":[1,{\"x\":\"y\"}]},\"none\":null,\"obj\":{},\"price\":10.0,\"ratio\":0.1,\"tags\":[\"a\",\"b\"],\"zero\":0}",
        "\"O'Brien <a&b> \\\"q\\\"\" 10.0 1e+21 18446744073709551615 null",
        "tfffff",
        "some",
        "[0:a:true:false][1:b:false:true]",
        "k=[1,{\"x\":\"y\"}];",
        "empty",
        "O'Brien <a&b> \"q\"/REPLACE",
        "O'Brien <a&b> \"q\" b east.orders",
        "true false true true true true",
        "false",
        "false",
        "false false true false",
        "0|0",
        "0",
        "noneid:1,name:old,price:1.5,",
        "REPLACE0aREPLACE0a",
        "f",
        "none",
        "none",
        "<render error>",
        "<render error>",
        "<render error>",
        "<render error>",
        "done",
        "a",
        "1y",
        "true false true 2 17",
        "yes",
        "a2b c",
        "{{after.id}}",
        "{{after.id}} y gone",
        "line1\n  inner\nline2",
    ];
    assert_eq!(rendered.len(), expected.len());
    for ((source, _), (rendered, expected)) in corpus().iter().zip(rendered.iter().zip(expected)) {
        assert_eq!(rendered, expected, "{source}");
    }
}
