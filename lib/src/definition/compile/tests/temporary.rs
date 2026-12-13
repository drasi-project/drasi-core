// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Temporary stores and `temporaryFile` state transfers (3.4, 3.7).

use std::path::Path;

use super::*;

fn compile_with_directory(
    text: &str,
    directory: Option<&Path>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (factories, providers) = (factories(), providers());
    let mut context = CompileContext::new(&factories, INSTANCE).with_provider_registry(&providers);
    if let Some(directory) = directory {
        context = context.with_temporary_directory(directory);
    }
    compile(&definition, &context)
}

const TEMPORARY: &str = r#"
version: 1
storage:
  scratch: {kind: test/temporary-indexes, temporary: true}
transformers:
  late: {kind: test/stateful, storage: scratch}
"#;

#[test]
fn a_temporary_store_needs_the_temporary_directory_and_its_location_is_left_to_drasi_lib() {
    let error = compile_with_directory(TEMPORARY, None).unwrap_err();
    assert!(refused_at(&error, "storage.scratch.temporary").contains("with_temporary_directory"));

    let desired = compile_with_directory(TEMPORARY, Some(Path::new("/tmp/drasi"))).unwrap();
    let ResourceEntry::Indexes {
        provider: drasi_contracts::resources::ProviderReference::Factory(selector),
        temporary,
        ..
    } = &desired.topology.resource_configurations[&ResourceId::try_new("storage/scratch").unwrap()]
    else {
        panic!("a temporary store is an indexes entry");
    };
    assert!(*temporary);
    // The location is filled when the store is constructed, each run.
    assert!(!selector.configuration.contains_key("path"));

    let written = TEMPORARY.replace("temporary: true}", "temporary: true, config: {path: /x}}");
    let error = compile_with_directory(&written, Some(Path::new("/tmp/drasi"))).unwrap_err();
    assert!(refused_at(&error, "storage.scratch.config.path").contains("DrasiLib fills"));

    let unmarked = TEMPORARY.replace("test/temporary-indexes", "test/volatile-indexes");
    let error = compile_with_directory(&unmarked, Some(Path::new("/tmp/drasi"))).unwrap_err();
    assert!(refused_at(&error, "storage.scratch.temporary").contains("marks no location"));
}

#[test]
fn a_temporary_file_transfer_needs_the_temporary_directory() {
    let text = r#"
version: 1
sources:
  orders: {kind: test/source}
transformers:
  late:
    kind: test/transformer
    inputs:
      - from: orders
        policy: {stateTransfer: {temporaryFile: {maxFileBytes: 1024}}}
"#;
    let error = compile_with_directory(text, None).unwrap_err();
    assert!(
        refused_at(&error, "transformers.late.inputs[0].policy.stateTransfer")
            .contains("with_temporary_directory")
    );
    compile_with_directory(text, Some(Path::new("/tmp/drasi"))).unwrap();
}
