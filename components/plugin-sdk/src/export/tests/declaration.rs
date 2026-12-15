// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The four lists at load and the declaration at the factory table: the
//! invariant, refusals, and fingerprints the SDK computes from the schema's
//! change marks.

use super::super::*;
use crate::checked_declaration;
use crate::config::{Field, Schema, ValueType};
use crate::contracts::{
    Capability, ChangeClass, Claim, ComponentId, ConfigurationRefusal, Fingerprints, IdentityGrade,
    InstanceDeclaration, KindCapabilities,
};
use crate::wire::{DeclareRequest, DeclareResponse};
use drasi_contracts::{ComponentRole, GraphChangeCodec};

const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);
const ID: &str = "92178c18-6de1-4403-8db3-9c9940289011";

/// What the fixture's `declare` answers, chosen by the configuration's
/// `answer` setting.
struct Fixture {
    lists: KindCapabilities,
}

fn schema() -> Schema {
    Schema::new([
        Field::new("answer", ValueType::String, false, "What declare answers.")
            .change(ChangeClass::Live),
        Field::new("query", ValueType::String, false, "State."),
        Field::new("poolSize", ValueType::Integer, false, "Runtime.").change(ChangeClass::Runtime),
        Field::new("password", ValueType::String, false, "Secret.").secret(),
    ])
}

impl Factory for Fixture {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source("fixture.source/declare", &schema())
            .with_kind_capabilities(self.lists.clone())
            .with_fingerprint_version(3)
    }
    fn configuration(&self) -> Schema {
        schema()
    }
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let answer = request.request.configuration["answer"]
            .as_str()
            .unwrap_or("volatile")
            .to_owned();
        match answer.as_str() {
            "volatile" => Ok(request.volatile_outputs()),
            "durable" => Ok(request
                .declaration()
                .providing(Claim::component(Capability::Persistence))
                .providing_on_outputs(&request.descriptor, DURABLE)),
            "secrets" => Ok(request
                .volatile_outputs()
                .requiring(Claim::component(Capability::Secrets))),
            "refuse" => Err(ConfigurationRefusal::at("query", "must not be empty").into()),
            "fail" => anyhow::bail!("unparseable"),
            "inconsistent" => Ok(request
                .declaration()
                .providing_on_outputs(&request.descriptor, DURABLE)),
            "fingerprinted" => Ok(request
                .volatile_outputs()
                .with_fingerprints(Fingerprints::fallback(3, &serde_json::json!({})))),
            "wrong-version" => Ok(request
                .volatile_outputs()
                .with_fingerprints(Fingerprints::fallback(1, &serde_json::json!({})))),
            other => anyhow::bail!("unknown answer {other}"),
        }
    }
    fn create(
        &self,
        _request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        anyhow::bail!("not built in these tests")
    }
}

fn lists() -> KindCapabilities {
    KindCapabilities::new()
        .with_provides(Claim::any_output(VOLATILE))
        .with_may_provide(Claim::any_output(DURABLE))
        .with_may_provide(Claim::component(Capability::Persistence))
}

fn definition(lists: KindCapabilities) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        "fixture-declare",
        "1",
        vec![Arc::new(Fixture { lists })],
        vec![GraphChangeCodec::schema()],
    )
}

fn request(configuration: serde_json::Value, unresolved: &[&str]) -> DeclareRequest {
    let metadata = Fixture { lists: lists() }.metadata();
    DeclareRequest {
        request: CreateRequest {
            id: ComponentId::try_new(ID).unwrap(),
            implementation: crate::metadata::implementation("fixture.source/declare"),
            configuration_version: 1,
            configuration,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        },
        descriptor: metadata
            .descriptor(ComponentId::try_new(ID).unwrap())
            .unwrap(),
        bound: Default::default(),
        unresolved: unresolved.iter().map(|place| (*place).to_owned()).collect(),
    }
}

/// Declares through the exported factory table, as a Host does.
fn declare_through_abi(request: &DeclareRequest) -> Result<DeclareResponse, Failure> {
    let exported = ExportedPlugin::new(definition(lists()).unwrap()).unwrap();
    let mut request = request.clone();
    request.request.implementation = exported.state.definition.metadata.factories[0]
        .implementation
        .clone();
    let payload = serde_json::to_vec(&request).unwrap();
    let mut plugin = abi::PluginHandle::null();
    let mut factory = abi::FactoryHandle::null();
    unsafe {
        exported.entry(&mut plugin).unwrap();
        transport::take_status((*plugin.vtable).factory.expect("factory")(
            plugin.state,
            0,
            &mut factory,
        ))
        .unwrap();
        let reply = transport::take_reply((*factory.vtable).declare.expect("declare")(
            factory.state,
            BorrowedBytes::new(&payload),
        ));
        (*factory.vtable).release.expect("factory release")(factory.state);
        (*plugin.vtable).release.expect("plugin release")(plugin.state);
        reply.map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }
}

#[test]
fn lists_are_checked_and_published_with_their_laws_at_load() {
    let definition = definition(lists()).unwrap();
    let published = &definition.metadata().factories[0].kind_capabilities;
    assert!(published
        .may_provide
        .contains(&Claim::any_output(Capability::RestartableOutput)));
    let invalid = [
        // A claim at a port the kind does not have.
        KindCapabilities::new().with_may_provide(Claim::output(
            VOLATILE,
            crate::contracts::PortId::try_new("missing").unwrap(),
        )),
        // A source has no inputs to require of.
        KindCapabilities::new().with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery)),
        // A slot the kind does not bind.
        KindCapabilities::new().with_may_require(Claim::slot(Capability::Persistence, "delivery")),
        // A connection capability provided by the component itself.
        KindCapabilities::new().with_provides(Claim::component(Capability::Replay)),
        // Overlapping lists.
        KindCapabilities::new()
            .with_provides(Claim::component(Capability::Persistence))
            .with_may_provide(Claim::component(Capability::Persistence)),
    ];
    for lists in invalid {
        let error = format!(
            "{:#}",
            PluginDefinition::new(
                "fixture.source/declare",
                "1",
                vec![Arc::new(Fixture {
                    lists: lists.clone()
                }) as Arc<dyn Factory>],
                vec![GraphChangeCodec::schema()],
            )
            .err()
            .unwrap_or_else(|| panic!("{lists:?} is refused at load"))
        );
        assert!(error.contains("capability lists"), "{error}");
    }
}

#[test]
fn the_invariant_is_enforced_at_declare() {
    let factory = Fixture { lists: lists() };
    let metadata = factory.metadata();
    let declared = |answer: &str| {
        checked_declaration(
            &factory,
            &metadata,
            &request(serde_json::json!({"answer": answer}), &[]),
        )
    };
    for answer in ["volatile", "durable"] {
        assert!(
            matches!(declared(answer), Ok(DeclareResponse::Declared(_))),
            "{answer}"
        );
    }
    // A claim outside the kind's lists is a defect, naming kind, site and
    // capability; never a refusal.
    let error = format!("{:#}", declared("secrets").unwrap_err());
    assert!(error.contains("fixture.source/declare"), "{error}");
    assert!(error.contains("`secrets` at the component"), "{error}");
    // So is a declaration inconsistent with itself.
    assert!(declared("inconsistent").is_err());
    // A factory's error is a refusal of the configuration, at its setting.
    assert_eq!(
        declared("refuse").unwrap(),
        DeclareResponse::Refused(ConfigurationRefusal::at("query", "must not be empty"))
    );
    assert!(matches!(
        declared("fail").unwrap(),
        DeclareResponse::Refused(ConfigurationRefusal { field: None, .. })
    ));
    // An instance missing what the kind always provides is refused too.
    let always = Fixture {
        lists: lists().with_provides(Claim::component(Capability::Persistence)),
    };
    assert!(checked_declaration(
        &always,
        &always.metadata(),
        &request(serde_json::json!({"answer": "volatile"}), &[])
    )
    .is_err());
}

#[test]
fn fingerprints_are_computed_from_marks_unless_the_factory_gives_them() {
    let factory = Fixture { lists: lists() };
    let metadata = factory.metadata();
    let fingerprints =
        |configuration: serde_json::Value, unresolved: &[&str]| match checked_declaration(
            &factory,
            &metadata,
            &request(configuration, unresolved),
        )
        .unwrap()
        {
            DeclareResponse::Declared(declaration) => declaration.fingerprints.unwrap(),
            refused => panic!("{refused:?}"),
        };
    let base = fingerprints(serde_json::json!({"query": "a", "poolSize": 1}), &[]);
    assert_eq!(base.version, 3);
    assert_eq!(
        base,
        crate::config::fingerprints(
            &metadata.configuration,
            3,
            &serde_json::json!({"query": "a", "poolSize": 1}),
            &[]
        )
    );
    let given = match checked_declaration(
        &factory,
        &metadata,
        &request(serde_json::json!({"answer": "fingerprinted"}), &[]),
    )
    .unwrap()
    {
        DeclareResponse::Declared(declaration) => declaration.fingerprints.unwrap(),
        refused => panic!("{refused:?}"),
    };
    assert_eq!(given, Fingerprints::fallback(3, &serde_json::json!({})));
    // Fingerprints of another version than the kind's are a defect.
    assert!(checked_declaration(
        &factory,
        &metadata,
        &request(serde_json::json!({"answer": "wrong-version"}), &[])
    )
    .is_err());
}

#[test]
fn the_factory_table_declares_refuses_and_rejects_defects() {
    let declared = declare_through_abi(&request(
        serde_json::json!({"answer": "durable", "query": "a"}),
        &[],
    ))
    .unwrap();
    let DeclareResponse::Declared(declaration) = declared else {
        panic!("{declared:?}")
    };
    assert!(declaration.claims().provides(
        DURABLE,
        &crate::contracts::Site::Output(crate::contracts::PortId::output())
    ));
    assert_eq!(declaration.fingerprints.unwrap().version, 3);
    assert_eq!(
        declare_through_abi(&request(serde_json::json!({"answer": "refuse"}), &[])).unwrap(),
        DeclareResponse::Refused(ConfigurationRefusal::at("query", "must not be empty"))
    );
    let defect = declare_through_abi(&request(serde_json::json!({"answer": "secrets"}), &[]))
        .expect_err("a claim outside the lists is an error of the plugin");
    assert_eq!(defect.code, abi::status::PROTOCOL);
    assert!(
        defect.message.contains("outside its lists"),
        "{}",
        defect.message
    );
}

#[test]
fn the_kind_of_the_request_must_be_the_factorys() {
    let mut other = request(serde_json::json!({}), &[]);
    other.request.configuration_version = 2;
    assert!(declare_through_abi(&other).is_err());
    assert_eq!(
        ComponentRole::Source,
        Fixture { lists: lists() }.metadata().role
    );
}

#[test]
fn the_kind_lists_admit_every_declaration_of_their_helpers() {
    use crate::contracts::{DeliveryGuarantee, KindSites, PermanentFailurePolicy};
    use crate::wire::kind_lists;
    let schema = schema();
    let at = |metadata: FactoryMetadata, bound: &[(&str, bool)]| {
        let mut request = request(serde_json::json!({}), &[]);
        request.descriptor = metadata
            .descriptor(ComponentId::try_new(ID).unwrap())
            .unwrap();
        request.bound = bound
            .iter()
            .map(|(slot, persistent)| {
                let claims = if *persistent {
                    vec![Claim::component(Capability::Persistence)]
                } else {
                    Vec::new()
                };
                ((*slot).to_owned(), claims)
            })
            .collect();
        request
    };
    let admitted = |lists: KindCapabilities,
                    request: &DeclareRequest,
                    declared: InstanceDeclaration| {
        let sites = KindSites::of(&request.descriptor).with_slots(["admission", "source_progress"]);
        lists.validate(&sites).expect("the lists are valid");
        lists
            .admits(&declared.claims(), &sites)
            .unwrap_or_else(|defect| panic!("{declared:?} is outside {lists:?}: {defect}"));
    };
    let source = || FactoryMetadata::source("fixture.source/plain", &schema);
    for bound in [&[][..], &[("admission", false)], &[("admission", true)]] {
        let request = at(source(), bound);
        admitted(
            kind_lists::volatile_source(),
            &request,
            request.source_declaration(request.volatile_outputs()),
        );
        admitted(
            kind_lists::untracked_source(),
            &request,
            request.source_declaration(request.declaration()),
        );
    }
    for persistent in [false, true] {
        let request = at(source(), &[("source_progress", persistent)]);
        admitted(
            kind_lists::progress_source("source_progress"),
            &request,
            request.progress_source_declaration("source_progress", persistent),
        );
    }
    let request = at(
        FactoryMetadata::continuous_model("fixture.continuous-model/plain", &schema),
        &[],
    );
    admitted(
        kind_lists::volatile_continuous_model(),
        &request,
        request.volatile_continuous_model(),
    );
    let request = at(
        FactoryMetadata::reaction(
            "fixture.reaction/plain",
            &schema,
            crate::contracts::ReactionCompletion::Handled,
        ),
        &[],
    );
    for guarantee in [
        DeliveryGuarantee::ExactlyOnce,
        DeliveryGuarantee::AtLeastOnce,
    ] {
        admitted(
            kind_lists::delivery_reaction(),
            &request,
            request.delivery_reaction(guarantee, PermanentFailurePolicy::Stall),
        );
    }
    admitted(
        KindCapabilities::new(),
        &request,
        request.unkeyed_reaction(PermanentFailurePolicy::Skip),
    );
}

/// An output may relay its input's starting state only through a state
/// projection the kind declares.
#[test]
fn a_relayed_starting_state_must_be_a_declared_projection() {
    use crate::contracts::{ComponentDescription, PortId};
    let relaying = InstanceDeclaration::new(
        ComponentDescription::undeclared()
            .with_relayed_starting_state(PortId::output(), PortId::input()),
    );
    let metadata = FactoryMetadata::continuous_model("fixture.continuous-model/relay", &schema());
    let error = metadata
        .relays_starting_state(&relaying)
        .expect_err("no projection is declared");
    assert!(error.to_string().contains("state projections"), "{error}");
    metadata
        .clone()
        .with_capabilities(crate::Capabilities {
            output_snapshots: vec![PortId::output()],
            output_projections: [(PortId::output(), PortId::input())].into(),
            ..crate::Capabilities::default()
        })
        .relays_starting_state(&relaying)
        .expect("a declared projection relays");
    metadata
        .relays_starting_state(&InstanceDeclaration::undeclared())
        .expect("nothing relayed");
}
