// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What is refused: every other definition while a change is open (rule 53), and what an
//! all-or-nothing request cannot ask.

use super::host::Host;
use super::*;
use crate::definition::DefinitionError;
use crate::management::{HostChange, PermanentValues};
use crate::test_fixtures::creation::BuilderFixtures as _;

const MORE: &str = "
version: 1
reactions:
  audit:
    { kind: test.reaction/scripted, bootstrap: none, inputs: [orders], config: { password: '${secret:vault/key}' } }
";

fn merge(text: &str) -> DefinitionRequest {
    let mut merged = request(text);
    if let DefinitionRequest::Apply { mode, .. } = &mut merged {
        *mode = ApplyMode::Merge;
    }
    merged
}

fn worded(text: &str, words: Words) -> DefinitionRequest {
    let mut request = request(text);
    if let DefinitionRequest::Apply { words: its, .. } = &mut request {
        *its = words;
    }
    request
}

/// Rules 11 and 53 (`aRefusalHasItsCause`): each kind of definition is refused at once with
/// the revision of the open change. A repeated request gets its receipt, and a fault and a
/// wrong revision are told first.
#[tokio::test]
async fn u5_every_other_definition_is_refused_while_a_change_is_open() {
    let scripts = Scripts::new();
    let store = Kept::new();
    let text = SHOP.replace("setting: 1", "setting: '${env:CARGO_PKG_NAME}'");
    let core = scripted::builder(&scripts)
        .with_configuration_store(Arc::new(store.clone()))
        .with_host_owner("console")
        .with_external_ids()
        .with_plugins(&Host)
        .with_definition_yaml(&text);
    let core = core.build().await.unwrap();
    let shop = Shop {
        scripts,
        store,
        core,
    };
    in_time("the start", shop.core.start()).await.unwrap();
    shop.settle().await;
    shop.core.save_snapshot("first").await.unwrap();
    let management = shop.management();
    let send = |request, expected, id: Option<&str>, mode| {
        let id = id.map(str::to_owned);
        in_time(
            "the request",
            management.apply_definition(request, expected, id, mode),
        )
    };
    let mode = all_or_nothing(HOUR);
    let opened = send(merge(MORE), None, Some("open"), mode).await.unwrap();
    let revision = opened.0.revision;
    let journal = shop.store.journal();

    let mut put = GraphDefinition::from_yaml(MORE).unwrap();
    let audit = put.reactions.remove("audit").unwrap();
    put.reactions.insert("console.audit".into(), audit);
    let host = DefinitionRequest::Host(HostChange {
        owner: "console".into(),
        put,
        remove: Vec::new(),
    });
    let permanent = DefinitionRequest::Permanent {
        selection: PermanentValues::All,
        words: Words::default(),
    };
    let same = GraphDefinition::from_yaml(&text).unwrap();
    let mut unchanged = same.clone();
    let more = GraphDefinition::from_yaml(MORE).unwrap();
    unchanged.reactions.extend(more.reactions);
    let unchanged = DefinitionRequest::Apply {
        definition: Box::new(unchanged),
        mode: ApplyMode::Replace,
        words: Words::default(),
        removals: Vec::new(),
        object: None,
    };
    let (supplied, dropped) = one_object("invoice");
    let another = merge(&MORE.replace("audit:", "ledger:"));
    let requests = [
        ("a whole definition", request(&text)),
        ("a partial one", another.clone()),
        ("one of a host", host),
        ("permanent values", permanent),
        ("an unchanged one", unchanged),
        ("an object", supplied),
    ];
    for (what, request) in requests {
        for mode in [RequestMode::default(), mode] {
            let refused = send(request.clone(), None, None, mode).await;
            let refused = refused
                .err()
                .unwrap_or_else(|| panic!("{what} is accepted"));
            assert!(is_open(&refused, revision), "{what}: {refused:#}");
        }
    }
    for mode in [RequestMode::default(), mode] {
        let restored = management.restore_snapshot("first".into(), revision, "s".into(), mode);
        let refused = in_time("the restore", restored).await.err().unwrap();
        assert!(is_open(&refused, revision), "{refused:#}");
    }
    assert_eq!(dropped.load(Ordering::SeqCst), 1);

    // A repeated request.
    let repeated = send(merge(MORE), Some(1), Some("open"), mode)
        .await
        .unwrap();
    assert_eq!(repeated.0, opened.0);
    let in_the_other = send(merge(MORE), None, Some("open"), RequestMode::default()).await;
    assert!(matches!(
        in_the_other.unwrap_err().downcast_ref(),
        Some(ManagementError::RequestConflict)
    ));
    // A wrong revision, and a fault.
    let late = send(another.clone(), Some(1), None, mode)
        .await
        .unwrap_err();
    assert!(matches!(
        late.downcast_ref(),
        Some(ManagementError::RevisionConflict { expected: 1, .. })
    ));
    let faulty = merge(&MORE.replace("test.reaction/scripted", "test.reaction/none"));
    let faulty = send(faulty, None, None, mode).await.unwrap_err();
    assert!(
        faulty.downcast_ref::<DefinitionError>().is_some(),
        "{faulty:#}"
    );

    assert_eq!(shop.store.journal(), journal);
    assert_eq!(shop.names(), ["audit", "big-orders", "email", "orders"]);
    shop.withdraw(revision).await.unwrap();
    send(another, None, None, RequestMode::default())
        .await
        .unwrap();
    shop.settle().await;
    shop.shut_down().await;
}

/// Each word is refused at its place, and nothing is opened. The restart that DrasiLib adds
/// for a component that will wait is no word of the request.
#[tokio::test]
async fn u5_a_word_is_refused_in_an_all_or_nothing_request() {
    let shop = Shop::started().await;
    let management = shop.management();
    let both = Words {
        replace: vec!["orders".into(), "big-orders".into()],
        begin_again: vec!["email".into()],
    };
    let sent = management.apply_definition(worded(SHOP, both), None, None, all_or_nothing(HOUR));
    let refused = in_time("the request", sent).await.unwrap_err();
    let refused = refused.downcast_ref::<DefinitionError>().unwrap();
    let places: Vec<_> = refused
        .issues
        .iter()
        .map(|it| it.location.as_str())
        .collect();
    assert_eq!(places, ["replace[0]", "replace[1]", "begin_again[0]"]);
    assert!(refused.to_string().contains("`big-orders`"), "{refused}");
    assert_eq!((shop.store.open(), shop.store.journal().len()), (None, 1));

    // Without `orders` the running `big-orders` waits for it.
    let source = "sources:\n  orders: { kind: test.source/scripted }\n";
    let without = SHOP.replace(source, "");
    let without = format!(
        "{without}  audit: {{ kind: test.reaction/scripted, inputs: [big-orders], config: {{ {SECRET} }} }}\n"
    );
    let accepted = shop.send(&without, all_or_nothing(HOUR)).await.unwrap();
    let change = accepted.change.unwrap();
    let directives = &change.directives[..];
    assert!(
        matches!(directives, [ChangeDirective::Restart(it)] if it.len() == 1),
        "{directives:?}"
    );
    in_time("a reconcile", management.reconcile())
        .await
        .unwrap();
    assert_eq!(shop.state("big-orders").await, LifecycleState::Running);
    shop.withdraw(accepted.revision).await.unwrap();
    shop.settle().await;
    let big_orders = shop.script("big-orders");
    assert_eq!(big_orders.count(Hook::Stop), 0);
    shop.shut_down().await;
}

/// A name has one component in the graph, and the old one is there until the change ends.
#[tokio::test]
async fn u5_another_kind_under_one_name_is_refused() {
    let shop = Shop::started().await;
    let other = SHOP.replace(
        "email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }",
        "email: { kind: drasi.reaction/results-view, inputs: [big-orders] }",
    );
    assert_ne!(other, SHOP);
    let refused = shop.send(&other, all_or_nothing(HOUR)).await.unwrap_err();
    let refused = refused.downcast_ref::<DefinitionError>().unwrap();
    assert_eq!(refused.issues.len(), 1, "{refused}");
    assert_eq!(refused.issues[0].location, "reactions.email.kind");
    assert_eq!((shop.store.open(), shop.store.journal().len()), (None, 1));
    // Best effort takes it.
    shop.send(&other, RequestMode::default()).await.unwrap();
    shop.settle().await;
    shop.shut_down().await;
}

/// The graph would have to give the old resource up before the change is applied. One that no
/// built component uses can change.
#[tokio::test]
async fn u5_a_resource_in_use_that_would_be_built_again_is_refused() {
    let with = |user: &str, uses: &str| {
        let corp = "identityProviders:\n  corp: { kind: drasi.identity-provider/test, config:";
        let email = "email: { kind: test.reaction/scripted,";
        let shop = SHOP.replace(email, &format!("{email} {uses}"));
        format!("{shop}{corp} {{ username: {user} }} }}\n")
    };
    let uses = "identity: corp, config: { needs: [identity] },";
    for (uses, is_refused) in [(uses, true), ("", false)] {
        let scripts = Scripts::new();
        let store = Kept::new();
        let core = scripted::builder(&scripts)
            .with_configuration_store(Arc::new(store.clone()))
            .with_plugins(&Host)
            .with_definition_yaml(with("ann", uses));
        let core = core.build().await.unwrap();
        let shop = Shop {
            scripts,
            store,
            core,
        };
        in_time("the start", shop.core.start()).await.unwrap();
        shop.settle().await;
        // It waits, so that it can be withdrawn.
        let audit = format!(
            "  audit: {{ kind: test.reaction/scripted, inputs: [orders], config: {{ {SECRET} }} }}\n"
        );
        let waits = with("bob", uses).replace("identityProv", &format!("{audit}identityProv"));
        let sent = shop.send(&waits, all_or_nothing(HOUR)).await;
        if is_refused {
            let refused = sent.unwrap_err();
            let refused = refused.downcast_ref::<DefinitionError>().unwrap();
            assert_eq!(refused.issues.len(), 1, "{refused}");
            assert_eq!(refused.issues[0].location, "identityProviders.corp");
            assert!(refused.to_string().contains("`email`"), "{refused}");
            assert_eq!(shop.store.open(), None);
            // Best effort builds it again.
            let changed = with("bob", uses);
            shop.send(&changed, RequestMode::default()).await.unwrap();
            shop.settle().await;
        } else {
            let revision = sent.unwrap().revision;
            shop.withdraw(revision).await.unwrap();
        }
        shop.shut_down().await;
    }
}

/// Rule 9: a store that refuses the acceptance, and one that refuses the put-back at first. In
/// the second case the object waits for a store that nothing gives, so nothing has taken it.
#[tokio::test(start_paused = true)]
async fn u6_an_object_is_let_go_when_the_store_refuses() {
    // A persistent store gets no write of such a request.
    let shop = Shop::started_on(Kept::not_persistent()).await;
    let management = shop.management();
    let count = |dropped: &AtomicUsize| dropped.load(Ordering::SeqCst);

    let (supplied, dropped) = one_object("invoice");
    shop.store.refuse_commits(1);
    let sent = management.apply_definition(supplied, None, None, all_or_nothing(HOUR));
    let refused = in_time("the request", sent).await.unwrap_err();
    assert!(
        refused.to_string().contains("the disk is full"),
        "{refused:#}"
    );
    assert_eq!((count(&dropped), shop.store.open()), (1, None));

    let (mut supplied, dropped) = one_object("invoice");
    if let DefinitionRequest::Apply { definition, .. } = &mut supplied {
        let entry = definition.reactions.get_mut("invoice").unwrap();
        entry.state_store = Some("disk".into());
    }
    let sent = management.apply_definition(supplied, None, None, all_or_nothing(HOUR));
    let (opened, _) = in_time("the request", sent).await.unwrap();
    assert_eq!(shop.store.open(), Some(opened.revision));
    shop.store.refuse_commits(1);
    let refused = shop.withdraw(opened.revision).await.unwrap_err();
    assert!(
        format!("{refused:#}").contains("the disk is full"),
        "{refused:#}"
    );
    assert_eq!(count(&dropped), 0);
    // The driver writes the put-back again by itself.
    shop.ends().await;
    shop.settle().await;
    assert_eq!((count(&dropped), shop.store.open()), (1, None));
    assert_eq!(shop.names(), ["big-orders", "email", "orders"]);
    shop.shut_down().await;
    assert_eq!(count(&dropped), 1);
}
