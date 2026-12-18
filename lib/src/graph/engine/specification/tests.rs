// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How DrasiLib asks a factory to declare an instance: secrets as
//! placeholders, what bound resources provide, the kind's lists, and the
//! lists and claims of the built-in and application kinds.

use super::*;
use drasi_contracts::{
    Capability, Claim, IdentityGrade, InstanceClaims, InstanceDeclaration, KindCapabilities,
    KindSites, PortDirection, PortId, Site,
};
use serde_json::json;

fn literal(value: serde_json::Value) -> ConfigurationValue {
    ConfigurationValue::Literal(value)
}

fn secret(key: &str) -> ConfigurationValue {
    ConfigurationValue::Reference {
        resource: ResourceId::try_new("secrets").expect("resource"),
        key: Arc::from(key),
        secret: true,
    }
}

fn descriptor() -> ComponentDescriptor {
    let schema = drasi_contracts::GraphChangeCodec::schema()
        .descriptor()
        .clone();
    ComponentDescriptor::try_new(
        crate::test_fixtures::component_id(9),
        vec![
            crate::graph::PortDescriptor::new(
                PortId::try_new("in").expect("port"),
                PortDirection::Input,
                schema.clone(),
                crate::graph::PipeRequirements::default(),
            ),
            crate::graph::PortDescriptor::new(
                PortId::try_new("out").expect("port"),
                PortDirection::Output,
                schema,
                crate::graph::PipeRequirements::default(),
            ),
        ],
    )
    .expect("descriptor")
}

#[test]
fn secrets_are_placeholders_at_any_depth_and_listed() {
    let written = BTreeMap::from([
        (Arc::from("host"), literal(json!("db"))),
        (Arc::from("password"), secret("secret:db")),
        (
            Arc::from("auth"),
            ConfigurationValue::Object(BTreeMap::from([
                (Arc::from("user"), literal(json!("u"))),
                (Arc::from("token"), secret("secret:token")),
            ])),
        ),
        (
            Arc::from("headers"),
            ConfigurationValue::Array(vec![literal(json!("a")), secret("secret:h")]),
        ),
    ]);
    let resolved = BTreeMap::from([
        (Arc::from("host"), json!("db")),
        (Arc::from("password"), json!("hunter2")),
        (Arc::from("auth"), json!({"user": "u", "token": "t0k3n"})),
        (Arc::from("headers"), json!(["a", "h3"])),
    ]);
    let mut unresolved = Vec::new();
    let masked = secret_placeholders(&written, &resolved, &mut unresolved);
    unresolved.sort();
    assert_eq!(unresolved, ["/auth/token", "/headers/1", "/password"]);
    assert_eq!(masked["password"], json!("${secret:db}"));
    assert_eq!(
        masked["auth"],
        json!({"user": "u", "token": "${secret:token}"})
    );
    assert_eq!(masked["headers"], json!(["a", "${secret:h}"]));
    assert_eq!(masked["host"], json!("db"));
}

#[test]
fn a_slot_provides_what_every_resource_bound_to_it_provides() {
    let persistent =
        || ResourceHandle::new(ResourcePurpose::StateStore, Arc::new(1u8)).with_persistence(true);
    let memory =
        || ResourceHandle::new(ResourcePurpose::StateStore, Arc::new(2u8)).with_persistence(false);
    let ids = |names: &[&str]| -> Vec<ResourceId> {
        names
            .iter()
            .map(|name| ResourceId::try_new(*name).expect("resource"))
            .collect()
    };
    let specification = ComponentSpecification {
        descriptor: descriptor(),
        role: ComponentRole::ContinuousModel,
        completion: None,
        implementation: ImplementationIdentity::try_new("test.continuous-model/kind", "1")
            .expect("identity"),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::from([
            (Arc::from("both"), ids(&["p1", "p2"])),
            (Arc::from("mixed"), ids(&["p1", "m"])),
            (Arc::from("unbuilt"), ids(&["later"])),
        ]),
    };
    let resources = BTreeMap::from([
        (ResourceId::try_new("p1").expect("id"), persistent()),
        (ResourceId::try_new("p2").expect("id"), persistent()),
        (ResourceId::try_new("m").expect("id"), memory()),
    ]);
    let bound = bound_claims(&specification, &resources);
    assert_eq!(bound["both"], [Claim::component(Capability::Persistence)]);
    assert!(bound["mixed"].is_empty());
    assert!(bound["unbuilt"].is_empty());
}

#[test]
fn a_refusal_at_build_names_the_setting_and_its_references() {
    let specification = ComponentSpecification {
        descriptor: descriptor(),
        role: ComponentRole::Source,
        completion: None,
        implementation: ImplementationIdentity::try_new("test.continuous-model/kind", "1")
            .expect("identity"),
        configuration_version: 1,
        configuration: BTreeMap::from([(
            Arc::from("groups"),
            ConfigurationValue::Reference {
                resource: ResourceId::try_new("env").expect("resource"),
                key: Arc::from("env:GROUPS"),
                secret: false,
            },
        )]),
        dependencies: BTreeMap::new(),
    };
    let refused = refused_for_build(
        &specification,
        drasi_contracts::ConfigurationRefusal::at("groups", "cannot exceed keys").into(),
    );
    let message = format!("{refused:#}");
    assert!(message.contains("at `groups`"), "{message}");
    assert!(
        message.contains("`${env:GROUPS}` as resolved for this build"),
        "{message}"
    );
    assert!(drasi_contracts::ConfigurationRefusal::of(&refused).is_some());
    let other = refused_for_build(&specification, anyhow::anyhow!("not a refusal"));
    assert_eq!(format!("{other:#}"), "not a refusal");
}

#[test]
fn built_in_declarations_stay_within_their_kinds_lists() {
    let descriptor = descriptor();
    let sites = KindSites::of(&descriptor).with_slots([
        "indexes",
        "source_progress",
        "storage",
        "processing",
    ]);
    let cases: Vec<(&str, KindCapabilities, InstanceDeclaration)> = vec![
        (
            "time merge, persistent",
            crate::graph::continuous_models::built_in_kind_capabilities("storage"),
            crate::graph::continuous_models::time_merge::time_merge_declaration(&descriptor, true),
        ),
        (
            "time merge, volatile",
            crate::graph::continuous_models::built_in_kind_capabilities("storage"),
            crate::graph::continuous_models::time_merge::time_merge_declaration(&descriptor, false),
        ),
        (
            "query on a persistent store",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, Some(true), true),
        ),
        (
            "query on memory",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, Some(false), true),
        ),
        (
            "query with no store known",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, None, true),
        ),
    ];
    for (name, lists, declaration) in cases {
        lists
            .validate(&sites)
            .unwrap_or_else(|defect| panic!("{name}: {defect}"));
        declaration
            .validate(&descriptor)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        lists
            .admits(&declaration.claims(), &sites)
            .unwrap_or_else(|defect| panic!("{name}: {defect}"));
    }
    let out = Site::Output(PortId::try_new("out").expect("port"));
    let persistent =
        crate::graph::query::indexed_declaration(&descriptor, Some(true), true).claims();
    assert!(persistent.provides(Capability::Persistence, &Site::Component));
    assert!(persistent.provides(Capability::OutputIdentity(IdentityGrade::Durable), &out));
    assert!(persistent.provides(Capability::Replay, &out));
    let memory = crate::graph::query::indexed_declaration(&descriptor, Some(false), true).claims();
    assert_eq!(
        memory.output_identity(&PortId::try_new("out").expect("port")),
        Some(IdentityGrade::Volatile)
    );
    assert!(!memory.provides(Capability::Persistence, &Site::Component));
}

/// The claims of every storage profile of the built-in continuous models and of
/// a declared query, each within its kind's lists.
#[test]
fn built_in_continuous_models_declare_the_claims_of_their_storage_profile() {
    use crate::graph::continuous_models::{built_in_declaration, built_in_kind_capabilities};
    use drasi_contracts::Claim;
    use std::collections::BTreeSet;
    let descriptor = descriptor();
    let input = || PortId::try_new("in").expect("port");
    let out = || PortId::try_new("out").expect("port");
    let sites = KindSites::of(&descriptor).with_slots(["indexes", "storage", "processing"]);
    let persistent = |slot: &str, starting_state: bool| {
        let mut provides = BTreeSet::from([
            Claim::component(Capability::Persistence),
            Claim::output(Capability::OutputIdentity(IdentityGrade::Durable), out()),
            Claim::output(Capability::Replay, out()),
            Claim::output(Capability::AtomicCommit, out()),
        ]);
        if starting_state {
            provides.insert(Claim::output(Capability::StartingState, out()));
        }
        let mut requires = BTreeSet::from([
            Claim::input(Capability::RestartableOutput, input()),
            Claim::component(Capability::StableComponentIds),
        ]);
        if !slot.is_empty() {
            requires.insert(Claim::slot(Capability::Persistence, slot));
            requires.insert(Claim::slot(Capability::IndexedState, slot));
        }
        (provides, requires)
    };
    let volatile = |starting_state: bool| {
        let mut provides = BTreeSet::from([Claim::output(
            Capability::OutputIdentity(IdentityGrade::Volatile),
            out(),
        )]);
        if starting_state {
            provides.insert(Claim::output(Capability::StartingState, out()));
        }
        (provides, BTreeSet::new())
    };
    let cases: Vec<(&str, KindCapabilities, InstanceDeclaration, _)> = vec![
        (
            "durable middleware",
            built_in_kind_capabilities("indexes"),
            built_in_declaration(&descriptor, true, "indexes"),
            persistent("indexes", false),
        ),
        (
            "volatile middleware",
            built_in_kind_capabilities("indexes"),
            built_in_declaration(&descriptor, false, "indexes"),
            volatile(false),
        ),
        (
            "persistent time merge",
            built_in_kind_capabilities("storage"),
            crate::graph::continuous_models::time_merge::time_merge_declaration(&descriptor, true),
            persistent("storage", false),
        ),
        (
            "query on a persistent store, atomic",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, Some(true), true),
            {
                let (provides, mut requires) = persistent("", true);
                requires.insert(Claim::slot(Capability::IndexedState, "indexes"));
                (provides, requires)
            },
        ),
        (
            "query on a persistent store, non-atomic",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, Some(true), false),
            {
                let (mut provides, mut requires) = persistent("", true);
                provides.remove(&Claim::output(Capability::AtomicCommit, out()));
                requires.insert(Claim::slot(Capability::IndexedState, "indexes"));
                (provides, requires)
            },
        ),
        (
            "query on memory",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, Some(false), true),
            {
                let (provides, mut requires) = volatile(true);
                requires.insert(Claim::slot(Capability::IndexedState, "indexes"));
                (provides, requires)
            },
        ),
        (
            "query with no store known",
            crate::graph::query::indexed_kind_capabilities(),
            crate::graph::query::indexed_declaration(&descriptor, None, true),
            (
                BTreeSet::from([Claim::output(Capability::StartingState, out())]),
                BTreeSet::new(),
            ),
        ),
    ];
    for (name, lists, declaration, (provides, requires)) in cases {
        lists
            .validate(&sites)
            .unwrap_or_else(|defect| panic!("{name}: {defect}"));
        lists
            .admits(&declaration.claims(), &sites)
            .unwrap_or_else(|defect| panic!("{name}: {defect}"));
        let claims = declaration.claims();
        assert_eq!(
            (
                claims.provides.into_iter().collect::<BTreeSet<_>>(),
                claims.requires.into_iter().collect::<BTreeSet<_>>()
            ),
            (provides, requires),
            "{name}"
        );
    }
}

#[test]
fn an_application_reaction_with_a_snapshot_input_requires_starting_state() {
    let factory = crate::application::ApplicationComponents::default()
        .factories()
        .expect("application factories")
        .into_iter()
        .find(|factory| factory.descriptor().role == ComponentRole::Reaction)
        .expect("application reaction factory");
    let schema = drasi_contracts::GraphChangeCodec::schema()
        .descriptor()
        .clone();
    let input = || PortId::try_new("in").expect("port");
    for snapshot in [false, true] {
        let mut ports = vec![crate::graph::PortDescriptor::new(
            input(),
            PortDirection::Input,
            schema.clone(),
            crate::graph::PipeRequirements::default(),
        )];
        if snapshot {
            ports.push(crate::graph::PortDescriptor::bootstrap(
                PortId::try_new("bootstrap").expect("port"),
                PortDirection::Input,
                schema.clone(),
                crate::graph::PipeRequirements::default(),
            ));
        }
        let specification = ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(crate::test_fixtures::component_id(4), ports)
                .expect("descriptor"),
            role: ComponentRole::Reaction,
            completion: None,
            implementation: factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        };
        let declared = factory
            .declare(&DeclareContext {
                specification: &specification,
                component_name: None,
                configuration: &BTreeMap::new(),
                unresolved: &[],
                inputs: &[],
                bound: &BTreeMap::new(),
            })
            .expect("declare");
        kind_admits(factory.as_ref(), &specification, &declared).expect("within its lists");
        assert_eq!(
            declared.claims().requires,
            if snapshot {
                vec![drasi_contracts::Claim::input(Capability::StartingState, input())]
            } else {
                Vec::new()
            }
        );
    }
}

#[test]
fn application_kinds_declare_their_lists_and_claims() {
    let factories = crate::application::ApplicationComponents::default()
        .factories()
        .expect("application factories");
    for factory in factories {
        let role = factory.descriptor().role;
        let mut dependencies = BTreeMap::new();
        for admission in [false, true] {
            if admission {
                dependencies.insert(
                    Arc::from("admission"),
                    vec![ResourceId::try_new("journal").expect("resource")],
                );
            }
            let ports = match role {
                ComponentRole::Source => vec![crate::graph::PortDescriptor::new(
                    PortId::try_new("out").expect("port"),
                    PortDirection::Output,
                    drasi_contracts::GraphChangeCodec::schema()
                        .descriptor()
                        .clone(),
                    crate::graph::PipeRequirements::default(),
                )],
                _ => vec![crate::graph::PortDescriptor::new(
                    PortId::try_new("in").expect("port"),
                    PortDirection::Input,
                    drasi_contracts::GraphChangeCodec::schema()
                        .descriptor()
                        .clone(),
                    crate::graph::PipeRequirements::default(),
                )],
            };
            let specification = ComponentSpecification {
                descriptor: ComponentDescriptor::try_new(
                    crate::test_fixtures::component_id(3),
                    ports,
                )
                .expect("descriptor"),
                role,
                completion: None,
                implementation: factory.descriptor().implementation.clone(),
                configuration_version: 1,
                configuration: BTreeMap::new(),
                dependencies: dependencies.clone(),
            };
            let declared = factory
                .declare(&DeclareContext {
                    specification: &specification,
                    component_name: None,
                    configuration: &BTreeMap::new(),
                    unresolved: &[],
                    inputs: &[],
                    bound: &BTreeMap::new(),
                })
                .expect("declare");
            kind_admits(factory.as_ref(), &specification, &declared).expect("within its lists");
            let identity = declared
                .claims()
                .output_identity(&PortId::try_new("out").expect("port"));
            match role {
                ComponentRole::Source => assert_eq!(
                    identity,
                    Some(if admission {
                        IdentityGrade::Durable
                    } else {
                        IdentityGrade::Volatile
                    }),
                    "{admission}"
                ),
                _ => assert!(declared.claims().is_empty()),
            }
        }
    }
}

/// A factory whose declaration claims `claims`, within `lists`.
struct Claiming {
    descriptor: FactoryDescriptor,
    claims: InstanceClaims,
    lists: KindCapabilities,
}

#[async_trait]
impl ComponentFactory for Claiming {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn kind_capabilities(&self) -> KindCapabilities {
        self.lists.clone()
    }
    fn declare(&self, _: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        Ok(InstanceDeclaration::undeclared().with_claims(self.claims.clone()))
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        _: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        Err(ComponentCreationError::terminal(anyhow::anyhow!(
            "not built"
        )))
    }
}

#[test]
fn drasi_lib_bounds_every_declaration_by_its_kinds_lists() {
    let factory = |claims: InstanceClaims, lists: KindCapabilities| Claiming {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test.continuous-model/claiming", "1")
                .expect("identity"),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: ConfigurationSchema::default(),
            dependencies: BTreeMap::from([(
                Arc::from("indexes"),
                ResourceRequirement::exactly_one::<u8>(ResourcePurpose::StateStore),
            )]),
        },
        claims,
        lists,
    };
    let specification = ComponentSpecification {
        descriptor: descriptor(),
        role: ComponentRole::ContinuousModel,
        completion: None,
        implementation: ImplementationIdentity::try_new("test.continuous-model/claiming", "1")
            .expect("identity"),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::new(),
    };
    let check = |factory: &Claiming| {
        let declared = factory
            .declare(&DeclareContext {
                specification: &specification,
                component_name: None,
                configuration: &BTreeMap::new(),
                unresolved: &[],
                inputs: &[],
                bound: &BTreeMap::new(),
            })
            .expect("declare");
        kind_admits(factory, &specification, &declared)
    };
    let slot = InstanceClaims::new().requiring(Claim::slot(Capability::Persistence, "indexes"));
    assert!(check(&factory(
        slot.clone(),
        KindCapabilities::new().with_may_require(Claim::slot(Capability::Persistence, "indexes"))
    ))
    .is_ok());
    let defect = check(&factory(slot.clone(), KindCapabilities::new()))
        .expect_err("a claim outside the lists");
    let message = format!("{defect:#}");
    assert!(
        message.contains("test.continuous-model/claiming"),
        "{message}"
    );
    assert!(
        message.contains("`persistence` at slot 'indexes'"),
        "{message}"
    );
    // A slot the kind does not have is refused too.
    let unknown = InstanceClaims::new().requiring(Claim::slot(Capability::Persistence, "other"));
    assert!(check(&factory(
        unknown,
        KindCapabilities::new().with_may_require(Claim::slot(Capability::Persistence, "other"))
    ))
    .is_err());
}

/// A kind whose own rule refuses an `authToken` shorter than 16 characters,
/// and records the values and placeholders each declaration saw.
struct TokenRule {
    descriptor: FactoryDescriptor,
    seen: std::sync::Mutex<Vec<(serde_json::Value, Vec<String>)>>,
}

#[async_trait::async_trait]
impl ComponentFactory for TokenRule {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn declare(&self, request: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        let token = request.configuration["authToken"].clone();
        self.seen
            .lock()
            .expect("seen")
            .push((token.clone(), request.unresolved.to_vec()));
        drasi_contracts::ConfigurationRefusal::ensure(
            token.as_str().is_some_and(|token| token.len() >= 16),
            "authToken",
            "must be at least 16 characters",
        )?;
        Ok(InstanceDeclaration::undeclared())
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        _: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        Err(ComponentCreationError::terminal(anyhow::anyhow!(
            "builds nothing"
        )))
    }
}

/// At a build, as at configuration, a plugin's refusal of a secret's
/// placeholder does not refuse the component: its rule judges the secret
/// this build resolved, never the reference's name. A literal, or a secret
/// that breaks the rule, is still refused at its setting.
#[test]
fn a_build_judges_the_secret_not_its_placeholder() {
    let rule = TokenRule {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test.reaction/token", "1")
                .expect("identity"),
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: true,
            },
            dependencies: BTreeMap::new(),
        },
        seen: Default::default(),
    };
    let specification = |token: ConfigurationValue| ComponentSpecification {
        descriptor: descriptor(),
        role: ComponentRole::Reaction,
        completion: None,
        implementation: rule.descriptor.implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::from([(Arc::from("authToken"), token)]),
        dependencies: BTreeMap::new(),
    };
    let build = |token: ConfigurationValue, value: &str| {
        rule.seen.lock().expect("seen").clear();
        let declared = declare_for_build(
            &rule,
            &specification(token),
            None,
            &BTreeMap::from([(Arc::from("authToken"), json!(value))]),
            &[],
            &Default::default(),
        );
        (declared, rule.seen.lock().expect("seen").clone())
    };
    let long = "a-token-of-twenty-chars";
    // `${secret:token}` is 15 characters: the placeholder alone is refused,
    // the secret it stands for is not.
    let (declared, seen) = build(secret("secret:token"), long);
    declared.expect("the secret meets the rule");
    let unresolved = vec!["/authToken".to_owned()];
    assert_eq!(
        seen,
        [(json!("${secret:token}"), unresolved.clone()), (json!(long), unresolved),]
    );
    // A secret that breaks the rule, and a literal, are refused there.
    for (token, value) in [(secret("secret:token"), "short"), (literal(json!("short")), "short")] {
        let error = build(token, value).0.expect_err("refused");
        assert_eq!(
            drasi_contracts::ConfigurationRefusal::of(&error)
                .and_then(|refusal| refusal.field.as_deref()),
            Some("authToken"),
            "{error:#}"
        );
    }
    // A placeholder the rule accepts is declared once, without the secret's
    // value; the component judges the secret itself when it is built.
    let (declared, seen) = build(secret("secret:a-long-enough-secret-name"), "short");
    declared.expect("declared");
    assert_eq!(
        seen,
        [(
            json!("${secret:a-long-enough-secret-name}"),
            vec!["/authToken".to_owned()]
        )]
    );
}

#[test]
fn a_refusal_of_a_placeholder_names_a_setting_at_or_inside_it() {
    let unresolved = ["/auth/token".to_owned(), "/headers/1".to_owned()];
    for (field, expected) in [
        (Some("auth.token"), true),
        (Some("auth.token.inner"), true),
        (Some("headers[1]"), true),
        (Some("headers[0]"), false),
        (Some("auth.tokens"), false),
        (Some("auth"), false),
        (None, false),
    ] {
        let refusal = drasi_contracts::ConfigurationRefusal {
            field: field.map(str::to_owned),
            message: "refused".into(),
        };
        assert_eq!(
            refused_at_placeholder(&refusal, &unresolved),
            expected,
            "{field:?}"
        );
    }
}
