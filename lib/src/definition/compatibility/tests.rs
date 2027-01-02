// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Check point 1: each rule that is checked on the whole state, with a definition that
//! passes and one that is refused, each refusal asserted at its place in the document and
//! naming its rule. `finding_16` is a combination of the 9 December scan that maps to a
//! rule (design §4).

use std::path::Path;

use drasi_contracts::Capability;

use super::{check_configuration, CheckContext, HostFacts};
use crate::definition::fixtures::{component_types, providers, INSTANCE};
use crate::definition::{
    compile, CompileContext, DefinitionError, GraphDefinition, GraphDefinitionExt,
};
use crate::graph as g;
use crate::management::DesiredInstance;

/// A host with a persistent configuration store, a temporary directory
/// and child instances: every scope requirement that is not the subject of
/// a test is met.
fn host() -> HostFacts {
    HostFacts::new()
        .with_configuration_store(true)
        .with_temporary_directory(Path::new("/drasi/tmp"))
        .with_child_instances(true)
}

fn compiled(text: &str, host: &HostFacts) -> Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap_or_else(|error| panic!("{error}"));
    let (component_types, providers) = (component_types(), providers());
    let context = CompileContext::new(&component_types, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(host);
    compile(&definition, &context)
}

/// Compiles `text` and matches the whole state it describes.
fn matched(text: &str, host: &HostFacts) -> Result<DesiredInstance, DefinitionError> {
    let desired = compiled(text, host)?;
    let (component_types, providers) = (component_types(), providers());
    check_configuration(
        &desired,
        &CheckContext::new(&component_types, &providers, host),
    )?;
    Ok(desired)
}

/// The message refusing `text` at `location`, which names `rule`; fails
/// listing every problem otherwise.
#[track_caller]
fn refused(text: &str, host: &HostFacts, location: &str, rule: &str) -> String {
    let error = matched(text, host).expect_err("the definition is refused");
    let issue = error
        .at(location)
        .unwrap_or_else(|| panic!("no problem at `{location}`; the problems are:\n{error}"));
    assert!(
        issue.message.contains(&format!("[{rule}]")),
        "`{location}` does not name [{rule}]: {}",
        issue.message
    );
    issue.message.clone()
}

#[track_caller]
fn accepted(text: &str, host: &HostFacts) -> DesiredInstance {
    matched(text, host).unwrap_or_else(|error| panic!("{error}"))
}

const STORES: &str =
    "stateStores:\n  main: {kind: test.state-store/indexes, config: {path: /data}}\n";

// --- (c) Scope -----------------------------------------------------------

/// M1.k, `graph_topology.qnt` T2: the state without its only secret store
/// is not refused for the references that used it; they wait for the
/// store they name.
#[test]
fn removing_the_only_secret_store_leaves_the_references_that_used_it_waiting() {
    let text = "version: 1\nsecretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /s, key: '${secret:k}'}}\nsources:\n  db: {kind: test.source/source, config: {password: '${secret:db}'}}\n";
    let mut desired = compiled(&text.replace(", key: '${secret:k}'", ""), &host())
        .unwrap_or_else(|error| panic!("{error}"));
    let (component_types, providers) = (component_types(), providers());
    let host = host();
    let context = CheckContext::new(&component_types, &providers, &host);
    check_configuration(&desired, &context).unwrap();
    // The whole state without the secret store and its entry.
    desired
        .providers
        .retain(|provider| provider.name != "vault");
    desired
        .topology
        .resources
        .retain(|resource| resource.purpose != g::ResourcePurpose::SecretStore);
    check_configuration(&desired, &context).unwrap_or_else(|error| panic!("{error}"));
}

/// `graph_topology.qnt` T2 (`ScopeNotProvided`): a component whose type needs an identity
/// is not refused when nothing gives one. It waits for one, or for the one its entry
/// names.
#[test]
fn identity_is_asked_of_the_scope() {
    let component_types = component_types();
    // What the type says that the component lacks, and the provider it is bound to.
    let asked = |desired: &DesiredInstance| {
        let component = &desired.topology.components[0];
        let g::ComponentConstruction::Factory(specification) = &component.construction else {
            panic!("`s` has a type");
        };
        let component_type = component_types.get(&specification.implementation).unwrap();
        let waits = {
            let given = g::component_type::Given {
                resources: &Default::default(),
                log: None,
            };
            component_type.unmet_needs(&component.name, specification, given)
        };
        let lacks: Vec<_> = waits
            .into_iter()
            .map(|wait| match wait {
                g::DependencyWait::Need { lacks, .. } => lacks,
                other => panic!("{other:?}"),
            })
            .collect();
        let bound = specification.dependencies.get("identity").cloned();
        let entry = |id: &g::ResourceId| desired.topology.resource_configurations.contains_key(id);
        let declared = bound.iter().flatten().all(entry);
        (lacks, bound.unwrap_or_default().len(), declared)
    };
    let need = drasi_contracts::contract::Need::Identity;
    let waiting = accepted(
        "version: 1\nsources:\n  s: {kind: test.source/needs-identity}\n",
        &host(),
    );
    assert_eq!(asked(&waiting), (vec![Some(need)], 0, true));
    // The entry names `azure`, which is absent: it waits for that one only.
    let named = accepted(
        "version: 1\nsources:\n  s: {kind: test.source/needs-identity, identity: azure}\n",
        &host(),
    );
    assert_eq!(asked(&named), (vec![], 1, false));
    let declared = accepted(
        "version: 1\nidentityProviders:\n  azure: {kind: test.identity-provider/identity}\nsources:\n  s: {kind: test.source/needs-identity, identity: azure}\n",
        &host(),
    );
    assert_eq!(asked(&declared), (vec![], 1, true));
}

/// `graph_topology.qnt` T2 (`environment`): the one answer to "does this
/// scope have `secrets` / `identity`". A declared store or provider counts
/// in the scopes that see it (an isolation group sees no application object
/// and no host's own provider), a resource that no declaration gives counts
/// in every scope, and the `${env:...}` resource is no secret store.
#[test]
fn a_scope_has_secrets_and_identity_from_the_stores_and_providers_it_sees() {
    use super::{scope_resources, Scope};
    use crate::definition::CONFIGURATION_RESOURCE;
    let has = |scope: &Scope, desired: &DesiredInstance| {
        scope_resources(scope, &desired.providers, &desired.topology.resources)
    };
    let group = Scope::Group("gpu".into());
    let both: std::collections::BTreeSet<Capability> =
        [Capability::Secrets, Capability::Identity].into();

    let mut desired = compiled(
        "version: 1\nsecretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /s}}\nidentityProviders:\n  corp: {kind: drasi.identity-provider/application}\nsources:\n  s: {kind: test.source/source, config: {password: '${env:PASSWORD}'}}\n",
        &host(),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert!(desired
        .topology
        .resources
        .iter()
        .any(|resource| resource.id.as_str() == CONFIGURATION_RESOURCE
            && resource.purpose == g::ResourcePurpose::SecretStore));
    assert_eq!(has(&Scope::Author, &desired), both);
    assert_eq!(has(&Scope::Owner("host".into()), &desired), both);
    // The group does not see the application provider `corp`.
    assert_eq!(has(&group, &desired), [Capability::Secrets].into());

    // A host's own store is in its owner's scope only.
    for provider in &mut desired.providers {
        provider.owner = Some("host".into());
    }
    assert!(has(&Scope::Author, &desired).is_empty());
    assert!(has(&group, &desired).is_empty());
    assert_eq!(has(&Scope::Owner("host".into()), &desired), both);
    assert!(has(&Scope::Owner("other".into()), &desired).is_empty());

    // With no declaration, the resources the program gave count everywhere;
    // the `${env:...}` resource never does.
    desired.providers.clear();
    assert_eq!(has(&group, &desired), both);
    desired
        .topology
        .resources
        .retain(|resource| resource.id.as_str() == CONFIGURATION_RESOURCE);
    assert_eq!(desired.topology.resources.len(), 1);
    for scope in [Scope::Author, Scope::Owner("host".into()), group] {
        assert!(has(&scope, &desired).is_empty(), "{scope:?}");
    }
}

/// `graph_topology.qnt` T2: the compiler's wait for the scope's secret store and the check
/// at a build give the same answer, in the instance's own scope and in an isolation
/// group's: a component that reads a secret of its scope waits exactly when its build would
/// be refused.
#[test]
fn the_wait_for_the_scopes_secret_store_is_the_checks_answer() {
    use crate::definition::ResourceRole;
    let application = "secretStores:\n  vault: {kind: drasi.secret-store/application}\n";
    let component_type =
        "secretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /s}}\n";
    // An `${env:...}` value is read through the `configuration` resource,
    // which is no secret store.
    let env = "  db: {kind: test.source/source, config: {password: '${env:PASSWORD}'}}\n";
    let (component_types, providers) = (component_types(), providers());
    let host = host();
    let context = CheckContext::new(&component_types, &providers, &host);
    let nowhere = crate::management::scope_resource(ResourceRole::SecretStore).unwrap();
    let cases = [
        ("", "", "", true),
        ("", ", isolation: gpu", "", true),
        ("", "", env, true),
        ("", ", isolation: gpu", env, true),
        (application, "", "", false),
        (component_type, "", "", false),
        (component_type, ", isolation: gpu", "", false),
    ];
    for (declared, placed, more, waits) in cases {
        let text = format!(
            "version: 1\nisolation:\n  gpu: {{}}\n{declared}sources:\n  s: {{kind: test.source/source, config: {{password: '${{secret:db}}'}}{placed}}}\n{more}"
        );
        let desired = accepted(&text, &host);
        let component = desired
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == "s")
            .expect("s");
        let id = component.descriptor.id();
        let at = crate::definition::error::Location::root();
        let read = super::locate::secret_references(component, &at);
        assert_eq!(read.len(), 1, "{text}");
        let built = super::check_build(&desired, &context, id);
        assert_eq!(read[0].1 == nowhere, waits, "{text}");
        assert_eq!(built.is_err(), waits, "{text}: {built:?}");
    }
    // A child instance has no application objects: the group's scope has none.
    let text = format!(
        "version: 1\nisolation:\n  gpu: {{}}\n{application}sources:\n  s: {{kind: test.source/source, isolation: gpu, config: {{password: '${{secret:db}}'}}}}\n"
    );
    let desired = accepted(&text, &host);
    let id = desired.topology.components[0].descriptor.id();
    super::check_build(&desired, &context, id).expect_err("the group has no secret store");
}

/// M1.m; finding 16: a temporary store provides no `persistence` and
/// requires the instance's temporary directory.
#[test]
fn finding_16_temporary_store_requires_temporary_storage_and_provides_no_persistence() {
    let text = "version: 1\nstateStores:\n  scratch: {kind: test.state-store/temporary-indexes, temporary: true}\nsources:\n  feed: {kind: test.source/feed}\ncontinuousModels:\n  q: {kind: test.continuous-model/stateful, stateStore: scratch, inputs: [feed]}\n";
    refused(
        text,
        &HostFacts::new()
            .with_configuration_store(true)
            .with_child_instances(true),
        "stateStores.scratch.temporary",
        "M1.m",
    );
    // With the directory it is accepted, and a persistent subscriber of a
    // process-local source on it is not refused: it keeps no persistent
    // state.
    accepted(text, &host());
}

// --- Relational rules -------------------------------------------------------

/// A state with a source `db` whose stored setting `late` its type refuses. No compile
/// gives it: a restored snapshot can.
fn refused_by_its_type() -> DesiredInstance {
    let mut desired = accepted(
        "version: 1\nsources:\n  db: {kind: test.source/source, config: {late: true}}\n",
        &host(),
    );
    let construction = &mut desired.topology.components[0].construction;
    let g::ComponentConstruction::Factory(specification) = construction else {
        panic!("`db` has a type");
    };
    specification.configuration.insert(
        "late".into(),
        g::ConfigurationValue::Literal("sometimes".into()),
    );
    desired
}

/// R7: what the component type refuses lands at the setting it names.
#[test]
fn a_component_types_own_rule_lands_at_its_setting() {
    let desired = refused_by_its_type();
    let (component_types, providers) = (component_types(), providers());
    let error = check_configuration(
        &desired,
        &CheckContext::new(&component_types, &providers, &host()),
    )
    .unwrap_err();
    let issue = error
        .at("sources.db.config.late")
        .unwrap_or_else(|| panic!("{error}"));
    assert!(issue.message.contains("[R7]"), "{error}");
}

/// R7 for a store and a secret store: its kind's own rules and declaration
/// land at the setting they name, instead of leaving what the store provides
/// unknown or the refusal to the Host.
#[test]
fn a_store_kinds_own_rule_lands_at_its_setting() {
    let message = refused(
        "version: 1\nstateStores:\n  main: {kind: test.state-store/indexes, config: {path: /refused}}\n",
        &host(),
        "stateStores.main.config.path",
        "R7",
    );
    assert!(message.contains("cannot use"), "{message}");
    accepted(&format!("version: 1\n{STORES}"), &host());
    let message = refused(
        "version: 1\nsecretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /refused, key: \"${env:VAULT_KEY}\"}}\n",
        &host(),
        "secretStores.vault.config.path",
        "R7",
    );
    assert!(message.contains("cannot read"), "{message}");
}

/// R7 is asked only of what a change adds or updates.
#[test]
fn an_unchanged_component_is_not_asked_again() {
    let current = refused_by_its_type();
    let (component_types, providers) = (component_types(), providers());
    let host = host();
    let context = CheckContext::new(&component_types, &providers, &host).with_current(&current);
    assert!(check_configuration(&current, &context).is_ok());
}

/// M1.j: a persistent configuration store requires every component to be
/// reconstructible; an object the program built is not, and is refused at
/// its entry (a definition cannot write one, so the state is given whole).
#[test]
fn persistent_configuration_requires_reconstructible_components() {
    let mut desired = accepted(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\n",
        &host(),
    );
    let mut object = desired.topology.components[0].clone();
    object.name = g::ComponentName::try_new("object").unwrap();
    object.descriptor = g::ComponentDescriptor::try_new(
        g::ComponentId::generate(),
        object.descriptor.ports().to_vec(),
    )
    .unwrap();
    object.construction = g::ComponentConstruction::External {
        binding: g::BindingToken::generate(),
    };
    desired.topology.components.push(object);
    let (component_types, providers) = (component_types(), providers());
    let error = check_configuration(
        &desired,
        &CheckContext::new(&component_types, &providers, &host()),
    )
    .unwrap_err();
    let message = &error
        .at("sources.object")
        .expect("refused at its entry")
        .message;
    assert!(message.contains("[M1.j]"), "{message}");
    // A memory configuration store asks for no reconstruction.
    let memory = HostFacts::new()
        .with_temporary_directory(Path::new("/drasi/tmp"))
        .with_child_instances(true);
    assert!(check_configuration(
        &desired,
        &CheckContext::new(&component_types, &providers, &memory)
    )
    .is_ok());
}

// --- The kind of the graph -----------------------------------------------

/// M1: the compiler takes a logged graph, and both check points refuse it until it can run.
/// At a start it refuses the instance, not one component. Step 16 of stage 7 deletes this.
#[test]
fn m1_a_logged_graph_is_refused_at_both_check_points_until_it_can_run() {
    let text = "version: 1\ngraph: {kind: logged, stateStore: disk}\nsources:\n  orders: {kind: test.source/source}\n";
    let logged = compiled(text, &host()).unwrap_or_else(|error| panic!("{error}"));
    let (component_types, providers) = (component_types(), providers());
    let host = host();
    let context = CheckContext::new(&component_types, &providers, &host);
    for error in [
        check_configuration(&logged, &context).unwrap_err(),
        super::check_creation(&logged, &context).unwrap_err(),
    ] {
        assert_eq!(error.issues.len(), 1, "{error}");
        let message = &error.at("graph.kind").expect("at the kind").message;
        assert!(message.contains("not built yet"), "{message}");
        assert!(message.contains("kind: memory"), "{message}");
    }
    accepted(&text.replace("logged, stateStore: disk", "memory"), &host);
}

/// The running example with this `graph` and this `stateStores`.
fn orders(graph: &str, stores: &str) -> String {
    format!(
        "version: 1\ngraph: {graph}\nstateStores: {{{stores}}}\nsources:\n  orders: {{kind: test.source/source}}\n"
    )
}

const LOGGED: &str = "{kind: logged, stateStore: disk}";
const DISK: &str = "disk: {kind: test.state-store/indexes, config: {path: /data}}";

/// Each start of an instance that keeps nothing gives new IDs, and the first write would erase
/// the whole log. What the store says of itself counts.
#[test]
fn m1_a_logged_graph_needs_a_kept_configuration() {
    let (component_types, providers) = (component_types(), providers());
    for is_kept in [true, false] {
        let mut host = host().with_configuration_store(is_kept);
        host.runs_a_logged_graph = true;
        let context = CheckContext::new(&component_types, &providers, &host);
        let logged = compiled(&orders(LOGGED, DISK), &host).unwrap();
        let answers = [
            check_configuration(&logged, &context).err(),
            super::check_creation(&logged, &context).err(),
        ];
        for answer in answers {
            assert_eq!(answer.is_none(), is_kept, "{answer:?}");
            let Some(error) = answer else { continue };
            assert_eq!(error.issues.len(), 1, "{error}");
            let message = &error.at("graph.kind").expect("at the kind").message;
            for why_and_what in ["new IDs", "`with_configuration_store`", "`kind: memory`"] {
                assert!(message.contains(why_and_what), "{message}");
            }
        }
        accepted(&orders("{kind: memory}", DISK), &host);
    }
}

/// T2: the store that `graph` names may be absent, and it may come. From then on it stays.
#[test]
fn t4_t2_a_store_of_the_log_that_was_never_there_is_waited_for() {
    let (component_types, providers) = (component_types(), providers());
    let mut host = host();
    host.runs_a_logged_graph = true;
    let [without, with] = ["", DISK].map(|stores| accepted(&orders(LOGGED, stores), &host));
    let of_memory = ["", DISK].map(|stores| accepted(&orders("{kind: memory}", stores), &host));
    for (before, after, is_taken) in [
        (&without, &without, true),
        (&without, &with, true),
        (&with, &with, true),
        (&with, &without, false),
        (&of_memory[1], &of_memory[0], true),
    ] {
        let context = CheckContext::new(&component_types, &providers, &host).with_current(before);
        let checked = check_configuration(after, &context);
        assert_eq!(checked.is_ok(), is_taken, "{checked:?}");
        let Err(error) = checked else { continue };
        assert_eq!(error.issues.len(), 1, "{error}");
        assert!(error.at("stateStores.disk").is_some(), "{error}");
    }
}
