// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Matching entries to the current components (7.2).

use super::*;

const SEED: &str = r#"
version: 1
sources:
  orders: {kind: test.source/feed}
  stock: {kind: test.source/feed}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders]}
"#;

#[test]
fn entries_keep_rename_and_receive_ids() {
    let current = compile_yaml(SEED).unwrap();
    let (orders, stock, late) = (
        id(&current, "orders"),
        id(&current, "stock"),
        id(&current, "late"),
    );
    assert_ne!(orders, stock);
    let next = compile_against(
        &format!(
            r#"
version: 1
sources:
  orders: {{kind: test.source/feed}}
  inventory: {{kind: test.source/feed, id: {stock}}}
  returns: {{kind: test.source/feed}}
continuousModels:
  late: {{kind: test.continuous-model/model, inputs: [orders, inventory]}}
"#
        ),
        Some(&current),
        &[],
    )
    .unwrap();
    assert_eq!(id(&next, "orders"), orders, "kept by name");
    assert_eq!(id(&next, "inventory"), stock, "renamed by id");
    assert_eq!(id(&next, "late"), late);
    let returns = id(&next, "returns");
    assert!(![&orders, &stock, &late].contains(&&returns), "new");
    assert_eq!(
        relationship(&next, "inventory", "late").definition.from,
        endpoint(&stock, "out")
    );

    // Without `id`, a changed kind is a removal and an addition.
    let replaced = compile_against(
        "version: 1\nsources:\n  orders: {kind: test.source/source}\n",
        Some(&current),
        &[],
    )
    .unwrap();
    assert_ne!(id(&replaced, "orders"), orders);
}

#[test]
fn ids_the_instance_does_not_have_need_permission() {
    let current = compile_yaml(SEED).unwrap();
    let chosen = ComponentId::generate();
    let text = format!("version: 1\nsources:\n  extra: {{kind: test.source/feed, id: {chosen}}}\n");
    let error = compile_against(&text, Some(&current), &[]).unwrap_err();
    assert!(
        refused_at(&error, "sources.extra.id").contains("needs instance.allowExternalComponentIds")
    );
    let error = compile_yaml(&text).unwrap_err();
    assert!(
        refused_at(&error, "sources.extra.id").contains("needs instance.allowExternalComponentIds")
    );

    let allowed = "instance: {allowExternalComponentIds: true}\n";
    let current = compile_yaml(&format!(
        "version: 1\n{allowed}sources:\n  orders: {{kind: test.source/feed}}\n"
    ))
    .unwrap();
    let desired = compile_against(&format!("{text}{allowed}"), Some(&current), &[]).unwrap();
    assert_eq!(id(&desired, "extra"), chosen);
    let error = compile_against(&text, Some(&current), &[]).unwrap_err();
    assert!(refused_at(&error, "instance.allowExternalComponentIds")
        .contains("cannot change after the instance is seeded"));
}

#[test]
fn a_kind_change_with_id_and_two_entries_for_one_component_are_refused() {
    let current = compile_yaml(SEED).unwrap();
    let orders = id(&current, "orders");
    let error = compile_against(
        &format!(
            r#"
version: 1
sources:
  orders: {{kind: test.source/source, id: {orders}}}
  stock: {{kind: test.source/feed, id: {orders}}}
"#
        ),
        Some(&current),
        &[],
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "sources.orders.kind"),
        format!(
            "component {orders} is kind `test.source/feed`; a component's kind cannot change in place, so remove `id` to replace it"
        )
    );
    assert_eq!(
        refused_at(&error, "sources.stock.id"),
        format!("`orders` and `stock` resolve to one component ({orders})")
    );

    let error = compile_against(
        &format!(
            r#"
version: 1
sources:
  renamed: {{kind: test.source/feed, id: {orders}}}
  orders: {{kind: test.source/feed}}
"#
        ),
        Some(&current),
        &[],
    )
    .unwrap_err();
    assert!(refused_at(&error, "sources.orders").contains("resolve to one component"));
}
