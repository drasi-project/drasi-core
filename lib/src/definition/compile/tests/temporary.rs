// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Temporary stores (3.7).

use std::path::Path;

use super::*;

fn compile_with_directory(
    text: &str,
    directory: Option<&Path>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (factories, providers) = (factories(), providers());
    let mut host = crate::definition::HostFacts::new();
    if let Some(directory) = directory {
        host = host.with_temporary_directory(directory);
    }
    let context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(&host);
    let desired = compile(&definition, &context)?;
    crate::definition::check_configuration(
        &desired,
        &crate::definition::CheckContext::new(&factories, &providers, &host),
    )?;
    Ok(desired)
}

const TEMPORARY: &str = r#"
version: 1
stateStores:
  scratch: {kind: test.state-store/temporary-indexes, temporary: true}
continuousModels:
  late: {kind: test.continuous-model/stateful, stateStore: scratch}
"#;

#[test]
fn a_temporary_store_needs_the_temporary_directory_and_its_location_is_left_to_drasi_lib() {
    let error = compile_with_directory(TEMPORARY, None).unwrap_err();
    assert!(
        refused_at(&error, "stateStores.scratch.temporary").contains("with_temporary_directory")
    );
    assert!(refused_at(&error, "stateStores.scratch.temporary").contains("[M1.m]"));

    let desired = compile_with_directory(TEMPORARY, Some(Path::new("/tmp/drasi"))).unwrap();
    let ResourceEntry::StateStore {
        provider: drasi_contracts::resources::ProviderReference::Factory(selector),
        temporary,
        ..
    } = &desired.topology.resource_configurations
        [&ResourceId::try_new("state-store/scratch").unwrap()]
    else {
        panic!("a temporary store is an indexes entry");
    };
    assert!(*temporary);
    // The location is filled when the store is constructed, each run.
    assert!(!selector.configuration.contains_key("path"));

    let written = TEMPORARY.replace("temporary: true}", "temporary: true, config: {path: /x}}");
    let error = compile_with_directory(&written, Some(Path::new("/tmp/drasi"))).unwrap_err();
    assert!(refused_at(&error, "stateStores.scratch.config.path").contains("DrasiLib fills"));

    let unmarked = TEMPORARY.replace(
        "test.state-store/temporary-indexes",
        "test.state-store/volatile-indexes",
    );
    let error = compile_with_directory(&unmarked, Some(Path::new("/tmp/drasi"))).unwrap_err();
    assert!(refused_at(&error, "stateStores.scratch.temporary").contains("marks no location"));
}

#[test]
fn a_temporary_store_is_volatile_whatever_its_provider_declares() {
    let text = |temporary: &str| {
        format!(
            r#"
version: 1
stateStores:
  scratch: {{kind: test.state-store/temporary-indexes, {temporary}}}
sources:
  orders: {{kind: test.source/feed}}
  tracked: {{kind: test.source/progress, stateStore: scratch}}
continuousModels:
  totals: {{kind: test.continuous-model/stateful, stateStore: scratch, inputs: [orders]}}
"#
        )
    };
    let specification =
        |desired: &DesiredInstance, name: &str| match &component(desired, name).construction {
            ComponentConstruction::Factory(specification) => specification.clone(),
            ComponentConstruction::External { .. } => panic!("`{name}` has no factory"),
        };
    let directory = Path::new("/tmp/drasi");

    // The same provider's store, kept: progress is saved and nothing is
    // volatile.
    let durable = compile_with_directory(&text("config: {path: /data}"), Some(directory)).unwrap();
    assert!(specification(&durable, "tracked")
        .dependencies
        .contains_key("source_progress"));
    assert_eq!(
        configuration(&durable, "totals")["volatile"],
        literal(json!(false))
    );

    // Temporary: as on `memory`.
    let temporary = compile_with_directory(&text("temporary: true"), Some(directory)).unwrap();
    assert!(specification(&temporary, "tracked").dependencies.is_empty());
    assert_eq!(
        configuration(&temporary, "totals")["volatile"],
        literal(json!(true))
    );
}
