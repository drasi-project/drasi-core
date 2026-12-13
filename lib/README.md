# DrasiLib

[![Crates.io](https://img.shields.io/crates/v/drasi-lib.svg)](https://crates.io/crates/drasi-lib)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](../LICENSE)

DrasiLib brings [Drasi](https://drasi.io/) change processing into a Rust
application as an embedded library. It keeps state up to date as data changes,
detects the changes that matter and notifies the parts of the application, or
the external systems, that act on them: in process, with no external
infrastructure. DrasiLib is part of the [Drasi project](https://github.com/drasi-project),
a [CNCF Sandbox](https://www.cncf.io/projects/drasi/) data change processing
platform.

```text
Sources  -->  Continuous models  -->  Reactions
Data in       State and change         Actions out
              detection
```

1. **Sources** bring changes into a graph of nodes and relationships, from
   databases, APIs, streams or the application itself.
2. **Continuous models** keep state from those changes. A **continuous query**
   runs a [Cypher](https://opencypher.org/) or
   [GQL](https://www.iso.org/standard/76120.html) query continuously and
   reports which result rows were added, updated or deleted.
3. **Reactions** receive the changes and act on them: call a webhook, write to
   a database, log, or run application code.

Components come from plugins, loaded as shared libraries or linked
statically, and the application can supply its own sources and reactions.
The [plugin catalogue](../docs/reference/plugins.md) lists the plugins in this
repository; new ones are written with the
[plugin SDK](../components/plugin-sdk/README.md).

## Quick start

This program declares an application source, a continuous query and an
application reaction in a graph definition, sends one change and prints the
reaction's result.

Add the dependencies to `Cargo.toml`. The paths assume the application sits
beside a `drasi-core` checkout:

```toml
[dependencies]
drasi-lib = { path = "../drasi-core/lib" }
drasi-host-sdk = { path = "../drasi-core/components/host-sdk" }
drasi-continuous-query = { path = "../drasi-core/components/continuous-models/query" }
tokio = { version = "1", features = ["full"] }
anyhow = "1"
```

`src/main.rs`:

```rust,ignore
use std::{num::NonZeroUsize, sync::Arc};

use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{
    ApplicationContext, ApplicationReaction, ApplicationSource, PropertyMapBuilder,
};
use drasi_lib::graph::{ConstructedComponent, QueryChangeCodec};
use drasi_lib::DrasiLib;

const DEFINITION: &str = r#"
version: 1
sources:
  sensors: {kind: application}
continuousModels:
  hot-sensors:
    kind: drasi.query/indexed
    inputs: [sensors]
    config:
      query: "MATCH (s:Sensor) WHERE s.temperature > 75 RETURN s.id AS id, s.temperature AS temperature"
reactions:
  alerts: {kind: application, completion: handled, inputs: [hot-sensors]}
"#;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Register the continuous query plugin, linked statically.
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(drasi_continuous_query::plugin()?)?)?;
    let resources =
        HostManagementResources::new(&plugins, drasi_continuous_query::default_middleware_registry())?;

    let (handles, mut sensors) = tokio::sync::mpsc::unbounded_channel();
    let (results, mut result) = tokio::sync::mpsc::channel(16);
    let core = DrasiLib::builder()
        .with_component_factories(plugins.factory_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_definition_yaml(DEFINITION)
        // The application's own source: a channel it writes changes into.
        .with_application_component("sensors", move |context: ApplicationContext| {
            let capacity = NonZeroUsize::new(64).expect("nonzero");
            let (source, handle) = ApplicationSource::channel_for(&context, capacity)?;
            handles.send(handle)?;
            Ok(ConstructedComponent::source(Box::new(source)))
        })
        // The application's own reaction: a callback for each change.
        .with_application_component("alerts", move |context: ApplicationContext| {
            let results = results.clone();
            let reaction = ApplicationReaction::callback_for(&context, move |input| {
                let results = results.clone();
                async move {
                    let changes = QueryChangeCodec::to_query_result(&input.envelope)?.results;
                    results.send(format!("{changes:?}")).await?;
                    Ok(())
                }
            })?;
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        })
        .build()
        .await?;
    core.start().await?;

    let sensors = sensors.recv().await.expect("the source is constructed");
    sensors
        .send_node_insert(
            "s1",
            vec!["Sensor"],
            PropertyMapBuilder::new()
                .with_string("id", "s1")
                .with_integer("temperature", 80)
                .build(),
        )
        .await?;
    println!("alert: {}", result.recv().await.unwrap_or_default());

    core.shutdown().await?;
    Ok(())
}
```

`cargo run` prints the added row:

```text
alert: [Add { data: Object {"id": String("s1"), "temperature": Number(80)}, row_signature: ... }]
```

From the drasi-core repository root, `cargo run --locked -p drasi-examples --example graph_runtime`
runs a similar program. The developer guide's
[first chapter](docs/developer-guide/README.md#1-run-your-first-application)
starts from a complete project with its toolchain.

## Documentation

| Read | For |
|---|---|
| [Developer guide](docs/developer-guide/README.md) | Learning drasi-lib, from a first application through composition, recovery, deployment and operation, to writing plugins of every type |
| [Technical reference](../docs/reference/README.md) | Looking things up: the graph definition format, settings, capabilities, errors, telemetry names, the plugin interface, the plugin catalogue and the API entry points |
| [Maintainers guide](docs/computation-graph-maintainers-guide.md) | The runtime's internals, for engineers changing drasi-lib |
| [Remaining work](docs/computation-graph-remaining-work.md) | Known issues, investigations and planned improvements |

The [API entry points](../docs/reference/api.md) say where to start in each
crate's rustdoc (`cargo doc --locked --no-deps -p drasi-lib --open`) and list
the crate features. To build and test drasi-core, see the
[contributor guides](../docs/contributing/how-to.md).

## Related projects

- [Drasi documentation](https://drasi.io/)
- [Drasi Platform](https://github.com/drasi-project/drasi-platform): Kubernetes deployment
- [Drasi Server](https://github.com/drasi-project/drasi-server): single-process and container deployment

## License

Apache License 2.0
