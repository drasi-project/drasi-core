# The drasi-lib developer guide

**drasi-lib is an embedded data-processing runtime for Rust applications.**
You connect **components** into a **graph** to ingest data, transform it,
maintain **state**, and perform actions. A graph can use custom processing logic,
**continuous queries** that maintain answers as data changes, or both. An extensible
library of **plugins** connects the graph to external systems, handling
change detection or ingestion and notification delivery for supported
integrations. Your application controls the graph's configuration, resources,
and lifecycle.

This is the **definitive developer guide for drasi-lib**: building applications
and extending the runtime with plugins of every role. It teaches you to design,
build, extend, and operate data-processing applications. It covers the library's programming
model and capabilities, from data ingestion and component composition to
continuous queries, state, recovery, configuration, lifecycle management, and
deployment. The chapters build on one another, taking you from your first
working application to advanced processing and operational concerns.

You will apply these concepts by building **Stockroom**, a running example
application that keeps a live view of products that need replenishment.
Stockroom evolves throughout the guide: it starts as a complete in-memory
program, gains processing and operational controls, connects to a real
database and webhook, learns to save its state and finish work after a restart,
and finally writes plugins of its own. The same techniques
apply to monitoring, data integration, event-driven automation, and other
embedded applications.

You should be comfortable with Rust, Cargo, and `async`/`await`. No prior knowledge
of Drasi, graph databases, or stream-processing frameworks is assumed.

Follow the main Stockroom path first; sections marked **Alternative** or
**Host profile** are choices, not additional steps required by that path.

| Running variant | What it teaches | What survives reopening |
|---|---|---|
| File lessons, beginning with `cargo run --locked` | Changing facts, queries, views and composition | The input file; processing is rebuilt |
| `--features persistence -- --state ...` in Part III | SQLite capture, query storage, retained alerts and saved reorders | Processing and reaction completion in the same state directory |
| `--features management -- managed ...` in Part IV | Graph definitions, factories and revisioned configuration | Configuration; this variant rebuilds its memory query from the file |
| `--features plugins -- ...` in Chapters 5, 9 and 18 and Part V | Loading plugins, plugins configured in a graph definition, and plugins Stockroom writes | The external system's own data; processing is rebuilt |

Read Parts I and II in order to build and operate an application. Continue with
Part III when it must survive a restart, Part IV when it needs saved
configuration, reusable factories, or process isolation, and Part V when you
write plugins of your own. Each chapter explains
what its example adds, gives you something to run or change, and ends with a
summary. The appendices and linked API documentation are references, not
prerequisites.

Saving an application's configuration and saving the data it has processed are
different tasks. You can learn them separately; the recovery chapters explain
how to combine them.

## Contents

**Part I - Build a working application**

1. [Run your first application](#1-run-your-first-application)
2. [Model changing data](#2-model-changing-data)
3. [Write continuous queries](#3-write-continuous-queries)
4. [Maintain an application view](#4-maintain-an-application-view)

**Part II - Compose and operate**

5. [Compose a processing pipeline](#5-compose-a-processing-pipeline)
6. [Control flow, ordering, and memory](#6-control-flow-ordering-and-memory)
7. [Own the runtime lifecycle](#7-own-the-runtime-lifecycle)
8. [Observe and diagnose the application](#8-observe-and-diagnose-the-application)
9. [Connect external systems](#9-connect-external-systems)

**Part III - Make processing recoverable**

10. [Make query state durable](#10-make-query-state-durable)
11. [Join snapshots to live input](#11-join-snapshots-to-live-input)
12. [Retain input and replay output](#12-retain-input-and-replay-output)
13. [Complete business work](#13-complete-business-work)
14. [Preserve transactions](#14-preserve-transactions)
15. [Capstone: a recoverable Stockroom](#15-capstone-a-recoverable-stockroom)

**Part IV - Build a deployable application**

16. [Turn components into reusable factories](#16-turn-components-into-reusable-factories)
17. [Save and restore an application](#17-save-and-restore-an-application)
18. [Change a running application](#18-change-a-running-application)
19. [Package and isolate extensions](#19-package-and-isolate-extensions)

**Part V - Extend drasi-lib with plugins**

20. [Write a source plugin](#20-write-a-source-plugin)
21. [Write a reaction plugin](#21-write-a-reaction-plugin)
22. [Write a continuous model plugin](#22-write-a-continuous-model-plugin)
23. [Write a bootstrap provider plugin](#23-write-a-bootstrap-provider-plugin)
24. [Write services and resource plugins](#24-write-services-and-providers)
25. [Test, package, sign and publish a plugin](#25-test-package-sign-and-publish-a-plugin)

[Appendix A: Vocabulary](#appendix-a-vocabulary) |
[Appendix B: API and example navigation](#appendix-b-api-and-example-navigation) |
[Appendix C: Query-language essentials](#appendix-c-query-language-essentials) |
[Appendix D: Settings reference](#appendix-d-settings-reference)

## Part I - Build a working application

Many applications need a current picture of their data and a way to respond
when something important changes. drasi-lib lets you maintain state such as
running totals, current inventory, or devices needing attention, and connect
changes in that state to notifications and actions.

An extensible library of source and reaction plugins connects that processing
to external systems. Sources automate the system-specific work of detecting or
receiving changes; reactions deliver results and notifications to external
destinations. For supported integrations, you configure and compose plugins
rather than develop custom change-capture and delivery code.

Continuous queries are a key use case. You declare the answer to maintain, and
the runtime reports additions, updates, and removals as input changes. A query
can join data from different external systems, maintain aggregates, and detect
time-based conditions without application code repeatedly fetching whole
datasets and comparing snapshots. You can also compose processing components
without a query, enabling live views, monitoring, data integration, and
event-driven workflows.

### 1. Run your first application

Keep Stockroom running while you edit an inventory file. You will lower a
product's quantity, see it enter the low-stock view, and restock it to make
the alert disappear. You control the input by editing and saving that file. At
the end of this chapter you will have Stockroom running from your own copy of
the starter and answering your edits.

#### Copy and run the starter

Install Rust through rustup. Start in the root of the `drasi-core` checkout
containing this book. The examples use that checkout's APIs, rather than an
arbitrary crates.io release. To obtain this development edition:

```sh
git clone --branch agentofreality-parallel-computation-graph https://github.com/drasi-project/drasi-core.git drasi-core
cd drasi-core
```

If you already have this edition locally, use that checkout instead.
Keep the book and its `stockroom` folder together with the matching library
revision; a different branch or a registry package is not a substitute.

Build plugin libraries from the same revision as the host application;
shared-library interfaces and record encodings must agree.

The final directory name **`drasi-core`** is significant: the supplied Cargo
paths expect it beside your application. The [starter project](stockroom)
includes its manifest, lockfile, pinned toolchain, source, and data files.
From the root of that checkout, copy it to a fresh sibling directory:

```sh
cp -R lib/docs/developer-guide/stockroom ../stockroom
cd ../stockroom
cargo run --locked
```

**Platform status:** these PowerShell commands have not been verified end to end
on Windows. The local walkthroughs have been exercised on macOS; the repository's
book-checking job runs on Linux. Qualify your chosen platform and backend before
depending on them in a deployment.

In Windows PowerShell, use the same clone command, then:

```powershell
Copy-Item -Recurse lib/docs/developer-guide/stockroom ../stockroom
Set-Location ../stockroom
cargo run --locked
```

Use a destination that does not already exist. Keep `stockroom` and `drasi-core`
beside each other so the supplied dependency paths remain valid.

Your copy contains these lesson files:

```text
stockroom/
  .gitignore
  Cargo.toml
  Cargo.lock
  rust-toolchain.toml
  rustfmt.toml
  inventory.json
  catalog.json
  encoded-inventory.json
  http-insert.json
  http-restock.json
  destination.json
  webhook_receiver.py
  connect.yaml  feed.yaml  notify.yaml  priority.yaml  snapshot.yaml
  summary.yaml  secrets.yaml  identity.yaml  tracked.yaml  current.yaml
  stored.yaml
  src/
    main.rs
    cli.rs
    network.rs
    connect.rs
    persistence.rs
    managed.rs
    ledger.rs
    extensions/
  plugin/
  tests/
    cli.rs
```

Begin with `inventory.json` and `src/main.rs`. The plugin-loading lessons of
Chapters 5 and 18 use `src/network.rs`. Chapter 9 and Part V run the YAML
graph definitions through `src/connect.rs`. Part III uses `src/persistence.rs`
and Part IV `src/managed.rs`. Stockroom's own plugin, written in Part V, is in
`src/extensions/`, and `plugin/` packages it as a loadable library
(Chapter 25); `src/ledger.rs` is its state store, which a host links
(Chapter 24). `src/cli.rs` owns terminal signals, concise error reporting,
and key generation. Cargo features select the optional integration and storage
dependencies.

#### Build prerequisites

The included `rust-toolchain.toml` selects the compiler. Rust needs the platform's
linker; the native-storage lessons also compile C/C++ code and use libclang:

| Platform | Initial build | SQLite/RocksDB lessons |
|---|---|---|
| macOS | Xcode Command Line Tools | The tools' C/C++ compiler and libclang normally suffice |
| Linux | C/C++ build tools, such as `build-essential` | Clang and libclang development libraries when absent |
| Windows | Visual Studio C++ Build Tools and a Windows SDK | A discoverable libclang; these instructions remain unqualified |

For example, Debian/Ubuntu's later native-build packages are
`build-essential clang libclang-dev`. If bindgen cannot locate libclang,
set `LIBCLANG_PATH` to the directory containing its shared library.
The starter and its selected normalization middleware do not require libjq.
libjq is needed only when you explicitly choose the jq middleware build.
The selected lessons do not require CMake.

Both the starter and repository root track `Cargo.lock`. Commands use `--locked`
so dependency resolution cannot silently change underneath a lesson. Use the
lockfile and source from the same revision. A lockfile mismatch is a setup
problem to resolve, rather than a reason to remove `--locked`.

The first build can take a little time. Once the application is ready, it prints:

```text
Starting Stockroom for low-stock. Press Ctrl-C to stop.
Ready. Watching inventory.json for saved changes.
```

Leave this terminal running. The first line always precedes result output;
an initial aggregate can appear before the final readiness line.

Stockroom sends diagnostic warnings to stderr and result lines to stdout.
For more diagnostics use `RUST_LOG=info cargo run --locked`; in PowerShell set
`$env:RUST_LOG = "info"` first. Stockroom sets up this logging itself before it
builds its instance; [Chapter 8](#own-the-applications-logging) explains how.

#### Make your first change

Open **your copied project's** `inventory.json` in an editor. It starts with:

```json
[
  {
    "sku": "bolts",
    "quantity": 8,
    "minimum": 5,
    "warehouse": "west"
  }
]
```

Quantity 8 is above minimum 5, so there is no low-stock result to print.
Change `quantity` from **8 to 3** and save the file. The running terminal shows:

```text
low-stock: [{"quantity":3,"sku":"bolts"}]
```

You changed the input, and the maintained answer changed with it. You did not
restart the application or ask it to run the query again.

Make the following edits one at a time, saving and observing the result after
each one:

| Edit `inventory.json` and save | Terminal output |
|---|---|
| Change quantity from 3 to 2 | `low-stock: [{"quantity":2,"sku":"bolts"}]` |
| Restock by changing quantity to 8 | `low-stock: []` |
| Lower quantity to 3 again | `low-stock: [{"quantity":3,"sku":"bolts"}]` |
| Remove the product object, leaving `[]` | `low-stock: []` |

Restocking removes a result even though the product still exists. Removing the
product also retracts its result, but for a different reason. Both changes
matter to a subscriber maintaining the current low-stock view.

Try changing a quantity between two values above the minimum. There is no new
low-stock output: the input changed, but the answer did not. Saving the same
inventory again likewise produces no notification.

The file source checks for a valid snapshot every 250 milliseconds and emits
changes only for products that were added, modified, or removed. Invalid JSON
or a read error produces a warning and leaves the last valid inventory intact;
fix and save the file to continue. It samples the file's current state, so edits
between reads can be coalesced. It is not a durable change log.

Restore the original product with quantity 8 before continuing. Press **Ctrl-C**
when you want to stop; the application awaits runtime shutdown.

#### Understand the query

Here is the query:

```cypher
MATCH (p:Product)
WHERE p.quantity < p.minimum
RETURN p.sku AS sku, p.quantity AS quantity
```

`MATCH` finds product nodes. `WHERE` decides which products belong in the answer.
`RETURN` determines the fields visible to the application. Quantity changes
are input; membership and value changes in this answer are output.

#### Follow one change through the program

```mermaid
flowchart LR
    File["Your saved inventory.json"] --> Inventory["Inventory source"]
    Inventory -->|out port / inventory stream| Pipe["edge backed by a bounded pipe"]
    Pipe -->|in port| Query["low-stock query"]
    Query -->|out port / query-result stream| Alerts["Alerts reaction: keyed result view"]
    Alerts --> Terminal["Terminal notification"]
```

The runtime owns `Inventory`, the query, and `Alerts`. `Inventory` compares
valid file snapshots and turns product changes into graph messages. The query
updates its answer, and `Alerts` maintains and prints the resulting view.
Bounded graph pipes connect the components.

A **source** produces changes; a **query** or **continuous model** processes them;
a **reaction** receives them and acts on them. A component that receives
another component's output is that component's **subscriber**. **Ports** name a component's inputs and outputs,
**edges** connect ports, and **pipes** implement transport and buffering.
A **stream** identifies one output's ordered emissions. Each component also
returns a **description** of what it guarantees, such as whether its progress
survives a restart, so the graph can check connections before data flows
([Chapter 5](#declare-what-a-component-guarantees)).
The reaction is where the application responds to changes. Reaction plugins
deliver the same changes to external systems.

#### Build components and give them names

Stockroom implements a small source and reaction directly in Rust. They implement
the graph's processing traits in process; they are not plugins.
Each `DrasiLib` owns one graph.

Stockroom runs its queries through the continuous query plugin
(`drasi-continuous-model-query`), loaded statically with
`PluginLibrary::from_definition`; `DrasiLib` has no built-in query runtime.
Every application that runs queries registers the plugin's query factory with
`with_query_factory`, `register_query_factory` or pipeline `query_factory`.
The [query plugin guide](../../../components/continuous-models/query/README.md)
shows both static plugin registration and dynamic loading. Both paths run
the same query implementation, with the evaluator in the `drasi-core` crate.

Use an existing component when it supports your integration. The small
file source makes the first exercise self-contained; Chapter 5 replaces it
with a packaged HTTP source and adds an SSE notification reaction without writing
network handlers.

The [complete source](stockroom/src/main.rs) and its adjacent modules form the
running companion for all five parts of the book. Its
memory-backed processing state and small file source are starting points:
state stores and source and reaction plugins support persistent state and
other external systems.

Each component has two separate values: a **name** for people and an **ID** for
the runtime. A `ComponentName`, such as `inventory`, is unique within the
instance and can be changed. A `ComponentId` is an immutable UUID. Connections
and stored state refer to IDs, so renaming a component does not disconnect it.

Normally you let Drasi assign IDs when accepting factory declarations, or derive
predictable ones from what makes each component the same; Chapter 16 shows both
paths. The first Stockroom intentionally constructs its objects
directly so you can follow their code without first learning factories. Its
small `component_id` helper supplies fixed example UUIDs, and its builder
explicitly permits external IDs. Those numeric values are arbitrary example
identities, not a way to turn names into UUIDs. Keep them unchanged when reopening
the persistent lesson's state. The saved-configuration lesson instead uses
library-assigned IDs and preserves them in its configuration store.

The first lesson declares one query for the low-stock answer. The companion's
`query_factory` loads the query plugin once and returns its query factory; its
`PluginQuery` helper builds the query's specification from that factory and
declares the resources the query uses. `low_stock_query` creates it and obtains
its result handle:

<!-- excerpt: stockroom/src/main.rs#query-construction -->
```rust
let query = PluginQuery::new(
    component_id(757),
    LOW_STOCK,
    "low-stock/out",
    &QueryExecutionSettings::default(),
    Arc::new(InMemoryStateStore),
)?;
let results = query.results();
```

The imports and query text are at the top of the companion. The memory
store, `InMemoryStateStore`, supplies the state needed to evaluate the
query. `PluginQuery::new` writes the plugin's settings: the query text, its
output stream and `outboxCapacity`, which bounds the recent outputs the query
retains for its subscribers. It is not the capacity of the connecting pipe.
Chapter 6 separates the buffers and Part III adds durable delivery tracking.
`query.results()` returns a `QueryReader`, which the program uses to wait until
the query has started. The application receives the query's results only
through its reactions: DrasiLib has no call that reads or subscribes to a
query's results directly. Obtain the reader before adding the query to the
component batch. Later lessons introduce configurable construction and query
settings.

`ComponentBatch` groups components and their connections. The query's `add`
declares the query component and its resources; the program adds the source and
reaction to the same batch:

<!-- illustration: component-members -->
```rust
let mut batch = query
    .add(ComponentBatch::builder(), "low-stock")?
    .source(ComponentName::try_new("inventory")?, Box::new(inventory))
    .reaction(ComponentName::try_new("alerts")?, Box::new(alerts));
```

An output has a named port and a stream identity. The companion's `endpoint`
helper builds a component/port pair. For example:

<!-- illustration: input-edge -->
```rust
batch = batch
    .bind_stream(
        endpoint(component_id(758), "out")?,
        StreamId::try_new("inventory/out")?,
    )
    .connect(
        EdgeDefinition::new(
            endpoint(component_id(758), "out")?,
            endpoint(component_id(757), "in")?,
        ),
        Box::new(BoundedPipeConfig { capacity: 8 }),
    );
```

The query output is bound and connected to the `in` port of the component named
`alerts` in the same way.
Declaring a port and connecting it are separate operations. Ports on known
components must have the declared names and compatible schemas; missing
dependencies can remain waiting for later connections.
`DrasiLib::start()` accepts those waits, so successful instance startup alone
does not establish that every component is processing. Stockroom bounds its
required components' readiness waits and reports the specific missing
connection when a deadline expires.

If a requested component fails to start, `start()` returns an error with a
`PartialStartError` cause.
Independent components may already be running, so inspect their observations and
call `stop()` or `shutdown()` before retrying. `is_running()` indicates that the
instance still owns started work; it does not certify every component's readiness.

Finally, the application gives the batch to its runtime owner:

<!-- excerpt: stockroom/src/main.rs#instance-build -->
```rust
let core = DrasiLib::builder()
    .with_allow_external_component_ids(true)
    .with_component_logging(component_logging()?)
    .with_id("stockroom")
    .with_components(batch.build()?)
    .build()
    .await?;
```

`DrasiLib` owns a **graph**: the connected processing components, their
resources, and their lifecycle. Starting the instance drives the file source,
query, and reaction together.

`with_component_logging` connects the instance to the logging that Stockroom
installed at the start of `main`, which writes to stderr because stdout carries
results. Without it, `build()` installs its own logger, and it fails when the
application already has one. [Chapter 8](#own-the-applications-logging) covers
logging.

#### Start, wait, and finish

Construction and execution are separate. Start the instance, then wait for
the components the application needs:

<!-- illustration: readiness -->
```rust
core.start().await?;
cli::wait_started(&core, "alerts", Duration::from_secs(5)).await?;
results
    .wait_ready(&core)
    .await
    .context("wait for query 'low-stock' readiness")?;
```

The complete program waits for all three components. Its `cli::wait_started`
helper includes the component name and observed dependency waits in timeout
errors. `QueryReader::wait_ready` bounds its wait with a deadline and reports
either a missed deadline or a failed start.

Processing continues while `main` waits for Ctrl-C. Each query output updates
the reaction's view; inputs that do not change the answer produce no output.
Saving the file is not a synchronous promise that processing has finished:
the terminal notification shows the view after the reaction handles a result.

The application also observes component failures. If a required component fails
after startup, Stockroom reports it, awaits cleanup, and exits unsuccessfully;
this behavior is independent of `RUST_LOG`. A reaction that is retrying a delivery
has not failed: Stockroom prints a notice and keeps running (Chapter 5).
On Ctrl-C, the program awaits `core.shutdown()` and reports any cleanup failure
before returning. This pattern matters even in a small program: Rust cannot
await runtime cleanup in `Drop`.

**Summary.** You have a complete embedded application with a live query, explicit
data connections, bounded queues, and awaited startup and shutdown. Next, make
the meaning of its input precise; query correctness begins with data identity.

**Try it.** Add a second product with a different SKU and quantity below its
minimum. Restock only the first product and predict which row remains.

### 2. Model changing data

Stockroom needs to distinguish a product changing from a different product
arriving. In this chapter, the input becomes a property graph with stable
identities, explicit update semantics, and source time. At the end of this
chapter you will know how Stockroom's source turns each saved file into
inserts, replacements and deletions of stable elements.

#### Describe entities, not query results

A property graph contains **nodes** and **relationships**. Both have identity,
labels, properties, and an effective time. A node might represent a product or
warehouse; a relationship might say that a product is stored in a warehouse.
The source describes these facts. It should not pre-filter products using the
low-stock condition: a restock must still reach the query so it can remove the
old result.

The file source parses each entry as a `Product`. Its `element` method maps
the product fields to the graph, including the optional payload used by the
normalization lesson:

<!-- excerpt: stockroom/src/main.rs#product-element -->
```rust
impl Product {
    fn element(&self, time: u64) -> Element {
        let mut properties = serde_json::json!({
            "sku": self.sku,
            "quantity": self.quantity,
            "minimum": self.minimum,
            "warehouse": self.warehouse,
        });
        if let Some(payload) = &self.payload {
            properties["payload"] = serde_json::json!(payload);
        }
        Element::Node {
            metadata: metadata(&self.sku, time),
            properties: ElementPropertyMap::from(properties),
        }
    }
}
```

When a SKU first appears, the source emits `SourceChange::Insert`; when the
same SKU's full file image changes, it emits `SourceChange::Replace`. Removing a SKU
from the file produces `SourceChange::Delete`. Its metadata helper is:

<!-- excerpt: stockroom/src/main.rs#element-metadata -->
```rust
fn metadata(sku: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("inventory", sku),
        labels: vec!["Product".into()].into(),
        effective_from: time,
    }
}
```

The element's identity is the pair **dataset namespace, element ID**, held in
`ElementReference`'s `namespace` and `element_id` fields. The namespace names a
set of data, never a component's editable name. An application source such
as Stockroom's file source chooses a dataset name, `inventory`. A source
plugin such as the PostgreSQL or HTTP source uses its component ID, the stable
UUID that renaming does not change ([Chapter 20](#publish-changes-from-next));
the gRPC source takes the namespace each change it receives carries. Either
way, `inventory/bolts` and
`catalog/bolts` are different elements. The `"Product"`
label describes the element's type; it does not identify an individual
product. A mutable property such as a display name is usually a poor element ID.
Renaming the `inventory` component leaves the `"inventory"` dataset namespace
unchanged. Conversely, changing that namespace makes the data describe different
elements even if the same component publishes it.

Use source-qualified references for relationship endpoints too.
`Element::Relation` contains `in_node` and `out_node` references as well as its
own metadata and properties. Changing a referenced node does not create a new
relationship identity. When the relationship itself has a business identity or
properties, publish it as an element rather than inferring it from equal values.

#### Distinguish inserts, patches, and deletions

The file source has a complete product image for each update. Other sources
may know only the changed fields. For a quantity-only update, they can send:

<!-- illustration: quantity-patch -->
```rust
fn quantity_update(sku: &str, quantity: i64, time: u64) -> SourceChange {
    SourceChange::Update {
        element: Element::Node {
            metadata: metadata(sku, time),
            properties: ElementPropertyMap::from(serde_json::json!({"quantity": quantity})),
        },
        removed_properties: std::collections::BTreeSet::new(),
    }
}
```

`removed_properties` names properties to delete from the element. It is empty
here because the update only sets `quantity`. An empty list is the usual case, but
it is explicit: removing a property is different from setting it to null.

The query retains `sku` and `minimum`. At the graph-change boundary:

| Change | Meaning |
|---|---|
| `Insert` | A full-row upsert. Repeating the same complete element is not another contribution to an aggregate. |
| `Update` | Merge the supplied properties into the element. Omitted properties remain. A supplied null stores null; a name in `removed_properties` removes that property. |
| `Replace` | Replace the element with the supplied full image: properties it omits are dropped, as one change rather than a delete followed by an insert. |
| `Delete` | Remove the element identified by its metadata. No property payload is required. |

The file is authoritative for each complete product row. `Replace` therefore
removes an optional `payload` when it disappears from the next saved image,
without changing the product's identity. A merge update with no explicit removals
would incorrectly retain that old property. The snapshot differ is:

<!-- excerpt: stockroom/src/main.rs#inventory-changes -->
```rust
fn inventory_changes<T: FileRow>(
    previous: &BTreeMap<String, T>,
    current: &BTreeMap<String, T>,
    time: u64,
) -> VecDeque<SourceChange> {
    let mut changes = VecDeque::new();
    for (sku, product) in current {
        match previous.get(sku) {
            None => changes.push_back(SourceChange::Insert {
                element: product.element(time),
            }),
            Some(old) if old != product => changes.push_back(SourceChange::Replace {
                element: product.element(time),
            }),
            Some(_) => {}
        }
    }
    for sku in previous.keys().filter(|sku| !current.contains_key(*sku)) {
        changes.push_back(SourceChange::Delete {
            metadata: row_metadata::<T>(sku, time),
        });
    }
    changes
}
```

Updates and deletions must use the original element reference. Generating a
new ID for each update creates different elements instead of updating one.
A live node and relationship cannot share one element identity; that collision
fails before modifying state.

Properties can contain scalars, lists, objects, temporal values, and the other
rich values Drasi represents (unsigned integers, durations, ranges and
references, for example). `ElementValue` and `ElementPropertyMap` preserve the
typed model, and the graph-change records carry those values without reducing
them to JSON. A string that looks like a date is still a string unless you
construct or parse a temporal value.

#### Follow an element into an envelope

An **element** is a domain fact: a Product node or a relationship. A **record**
is its schema-defined identity and encoded image. A **change operation** says
what to do with a record. A **change set** groups operations under one schema,
and a **ChangeEnvelope** carries that set with stream metadata and context:

```text
SourceChange / Element
  -> GraphChangeCodec
  -> ChangeEnvelope
       system metadata: emitting stream, sequence, optional timestamp, ordering
       change set: schema + identity + ordered operations
         operation: kind + record/reference + available images
       annotations and lineage: attribution and derivation context
```

The operation and the image answer different questions. `RecordImage::Full`
claims a complete image; `Patch` carries changes to known fields; `Partial`
contains only available information and does not claim completeness. Null is a
value, not a removal. A subscriber must understand the image it receives.

| Domain change | Shared operation | How to apply it |
|---|---|---|
| `SourceChange::Insert` | Added with a full `after` image | Upsert the complete element |
| `SourceChange::Update` | Updated in Patch mode | Set supplied properties and remove explicitly named properties; keep other known fields |
| `SourceChange::Replace` | Updated in Replace mode with full `after` | Replace the old image, dropping omitted properties |
| `SourceChange::Delete` | Deleted with a validated record reference | Remove by identity; a before image is optional |
| Query result update | Updated in Replace mode with full result-node `after` | Replace that row in a keyed view; Chapter 4 uses this guarantee |

Applying a patch without a saved base can construct an element from the known
properties. That does not turn partial knowledge into a producer-authoritative
full image. Whether those fields suffice for a query or another subscriber is a separate
question.

The standard graph encoding preserves rich values and their numeric meaning,
but not always the integer variant: a nonnegative integer you send as a signed
integer may come back as an unsigned one, with the same value. JSON remains a
presentation boundary.

Several operations in one envelope are processed together by the receiving
contract, but collection alone is not proof of a database commit. A complete
source transaction also carries validated completeness metadata; Part III
introduces that separate promise.

<a id="keep-the-layers-of-identity-separate"></a>

#### Keep identity scopes separate

Start with three everyday distinctions:

| Value | Example | Meaning |
|---|---|---|
| Component name | `inventory` | Editable name used by application code and operators |
| Component ID | A `ComponentId` UUID | Stable identity used by graph connections and processing state |
| Element reference | `inventory/bolts` | A particular product in a dataset |

`ComponentName::try_new` validates a nonempty, case-sensitive name without
whitespace or control characters. It does not register a component.
`ComponentId::try_new` parses a UUID; it never hashes a name or looks one up.
A UUID-looking name is still a name. The typed APIs make the choice explicit:

<!-- illustration: component-selection -->
```rust
let name = ComponentName::try_new("low-stock")?;
let handle = core.component_by_name(&name)?;
let id = handle.id().clone();
let before = core.get_continuous_model_status_by_name(&name).await?;

core.rename_component_by_id(&id, ComponentName::try_new("needs-reorder")?)
    .await?;
let after = core.get_continuous_model_status_by_id(&id).await?;
```

The two calls can see different states if the query changes between them, but
they address the same query. Names are unique across component kinds in an instance.
Renaming does not change connections, saved state, or an already obtained handle.
If another component later takes the old name, a new name lookup finds that
new component; an ID lookup still identifies the original.

Name-based operations resolve once to an ID when the operation is admitted.
A later rename or name reuse does not redirect an operation already in flight.
Use `*_by_name(&ComponentName)` for a current human-facing selection and
`*_by_id(&ComponentId)` when retaining a specific component's identity.
Handles additionally identify a construction generation, so replacing an
object can invalidate an old handle without changing the component's UUID.

Configuration uses the same explicit distinction:

<!-- illustration: component-references -->
```rust
use drasi_lib::config::ComponentReference;

fn references(id: ComponentId) -> anyhow::Result<()> {
    let by_name = ComponentReference::by_name(ComponentName::try_new("inventory")?);
    let by_id = ComponentReference::by_id(id);
    assert_eq!(serde_json::to_value(by_name)?, serde_json::json!("inventory"));
    assert!(serde_json::to_value(by_id)?.get("id").is_some());
    Ok(())
}
```

A JSON string selects a name; `{"id":"<uuid>"}` selects an ID. A port name such
as `out`, an output alias such as `low-stock`, and a `StreamId` are separate
values. Renaming a component does not rewrite those strings. This is why
Stockroom's data namespace and notification label can remain unchanged after
a component rename.

**Try it.** Run
`cargo test --locked component_identity_and_lifecycle -- --nocapture`.
The test renames a component, reuses its former name for a second component,
and proves that the original ID and handle still select the original object.
Chapter 7 explains the lifecycle trace printed by the same test.

Use those identities for everyday application code. The additional counters
used to resume delivery belong in
[Chapter 12](#distinguish-input-output-and-replay-positions), where you will have
a persistent application to apply them to.

#### Supply meaningful time

`effective_from` is the source's effective time in **milliseconds**. It is not
an output sequence or the time a downstream subscriber happened to receive the
change. Stockroom timestamps changes when it reads a valid file snapshot, using
Unix epoch milliseconds. That is an observation time: the file source does not
claim to know the exact instant a person made each edit. A connector with an
upstream change timestamp should preserve that timestamp instead.

The evaluator reports and skips mutations that are strictly older than the
element's accepted source time. Equal-time changes follow admitted order.
Deleting an absent element still records the deletion's effective time, so an older
insertion cannot resurrect it after recovery. Those recorded times are not
automatically expired without an appropriate retention contract.

Do not use a receive timestamp to disguise unavailable source time. If an
upstream system cannot provide ordering or time guarantees, that limitation
belongs in the source's contract.

#### Publish through a source

The graph calls the source's `next` method. Stockroom drains the changes from
its latest valid file comparison, then waits for another poll. Unchanged files
produce no changes. `FileSource<T>` shares this polling behavior between product
and warehouse files; `T::SOURCE` supplies `inventory` or `catalog`. Its publication
branch is:

<!-- excerpt: stockroom/src/main.rs#source-publication -->
```rust
if let Some(change) = self.pending.pop_front() {
    self.sequence = self.sequence.checked_add(1).context("sequence exhausted")?;
    return Ok(Some(OutputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("out")?,
        envelope: GraphChangeCodec::encode_change(
            change,
            self.stream.clone(),
            self.sequence,
            None,
        )?,
    }));
}
```

`GraphChangeCodec` translates the typed graph change into a `ChangeEnvelope`.
The source does not write its own JSON wire format. `None` in the codec call
means that this example supplies no envelope-level source timestamp; the
element still has `effective_from`. A source-time merger needs that additional
timestamp, as Chapter 6 explains.

`execution_context` carries tracing metadata alongside the envelope. It is
never stored and never changes processing results. A source that receives
trace headers, such as an HTTP request's `traceparent`, builds it with
`ExecutionContext::from_w3c_headers`; the file source has no incoming trace, so
it uses the default. Continuous models pass their input's context on to their
outputs, as `Audit` does in Chapter 5.
[Chapter 8](#enable-observability-in-your-application) shows how to export traces.

Returning `Ok(None)` means **finite exhaustion**, not "no data right now."
A listening source should wait while idle. A lost database connection should
surface an error or an explicit recovery operation, not masquerade as normal
end of input.

`Inventory` also implements `Component`. Its descriptor declares
one output, `out`, with the `GraphChangeCodec` schema, and its description
says that its progress lives in memory; Chapter 5 explains descriptions. Its
`initialize` hook validates
and loads the file once for that object. A later stop/start preserves any changes still awaiting
emission. The graph owns the polling work, so the source has no independently
spawned watcher to stop or join. Chapter 7 shows all of its lifecycle hooks.

**Summary.** Stable source-qualified identity makes updates and deletions
meaningful. Explicit images and timestamps prevent accidental replacement,
stale resurrection, and invented ordering. The source now supplies facts the
query can maintain rather than approximations of the desired answer.

### 3. Write continuous queries

The first query finds individual low-stock products. Extend that answer to
warehouse totals, joined catalog data, and conditions that depend on time.
These are changes to the maintained calculation, not new polling loops. At the
end of this chapter you will have run queries that total, join and wait, each
maintained as the file changes.

#### Think in changing answer sets

For each accepted input, Drasi updates the query's graph and emits differences
in its answer. A change can add a result, change its values, remove it, or
produce no visible difference. One input can affect several result rows.

The low-stock query illustrates three cases:

| Input | Answer |
|---|---|
| Product quantity becomes 3, below minimum 5 | Add the product |
| Quantity becomes 2 | Change the existing answer row |
| Quantity becomes 8 | Remove the row, while retaining the product in query state |

An empty answer is a valid state. It does not mean the query is stopped.
Conversely, a running component is not evidence that an expected business
condition occurred.

The query plugin's `language` setting, `cypher` (the default) or `gql`,
selects the parser; both use the continuous evaluator. GQL is the graph query language,
not GraphQL. Use the syntax and functions supported by Drasi rather than
assuming compatibility with every feature of another graph database.

#### Aggregate by warehouse

The companion's products also have a `warehouse` property. Stop Stockroom with
Ctrl-C, restore the original one-product file with quantity 8, and restart your
copied project in aggregation mode:

```sh
cargo run --locked -- totals
```

This mode uses a query named `stock-by-warehouse`:

```cypher
MATCH (p:Product)
RETURN p.warehouse AS warehouse, sum(p.quantity) AS total
```

The non-aggregate projection groups the answer by warehouse. Its initial total
comes from the current file:

```text
stock-by-warehouse: [{"total":8.0,"warehouse":"west"}]
```

Change quantity to 3 and save. The total becomes 3.0. Change it to 2, then 8,
saving each time: both edits change the total, even though 8 did not belong in
the low-stock query's answer. Remove the product, leaving `[]`, and the
maintained total becomes 0.0.

When one product changes, the corresponding aggregate changes. It is not an
independent event to add to a counter in application code; the output describes
the new maintained total. This sum produces a floating-point value and a
default zero for the emptied group. Deleting the last product therefore does
not have the same output shape as deleting a low-stock match.

For grouped applications, include keys that identify the business group in
the projection. A terminal `sum` can keep a default-valued row after its last
contribution disappears, as this example does. To remove zero-total groups,
filter **after aggregation**:

```cypher
MATCH (p:Product)
WITH p.warehouse AS warehouse, sum(p.quantity) AS total
WHERE total > 0
RETURN warehouse, total
```

Keep the original `west` product at quantity 8. In `totals` mode, add a second
product with a distinct SKU, warehouse `east`, and quantity 3; save, then remove
only that second product and save again. The `east` group remains at 0.0 and
`west` remains at 8.0.

Repeat those edits with `cargo run --locked -- totals-filtered`. The `east`
row disappears, leaving only `west` at 8.0. The whole result becomes `[]` only
when every group fails the post-aggregation filter. This contrast separates
an empty group from an empty answer.
Optional matches can retain a result when a related record is absent; decide
how the application should represent those null values.

For a small ungrouped example, `MATCH (p:Product) RETURN sum(p.quantity) AS total`
illustrates the default-row boundary:

| Change | Maintained terminal sum |
|---|---|
| First product has quantity 0 | A visible row with total 0 is established |
| Delete that zero-valued product | The row stays 0; there is no visible 0-to-0 notification |
| Add a product with quantity 10 | The same maintained total becomes 10 |
| Delete it | The total returns to its default 0 rather than deleting the row |

An intermediate aggregate can have a different row lifecycle:
`MATCH (p:Product) WITH sum(p.quantity) AS total RETURN total` adds a zero row for
a first zero contributor and removes that row when the last contributor leaves.
Do not convert aggregate default flags into unconditional deletion instructions;
they describe contribution/default state, not a universal rule for every aggregate.

Continuous answers are not an ordered page. `ORDER BY`, `LIMIT`, and `SKIP`
are not supported. Sort and page a maintained application view when presenting
results to a user.

#### Join another source

Run the join lesson in your Stockroom directory:

```sh
cargo run --locked -- join
```

Set the product quantity to 3 and save `inventory.json`. The second source
reads the supplied `catalog.json`, which starts with
`{"code":"west","name":"West warehouse"}` inside an array. The result is:

```text
warehouse-alerts: [{"quantity":3,"sku":"bolts","warehouse":"West warehouse"}]
```

Change the warehouse name to `"West depot"` in `catalog.json` and save it.
The result changes even though you did not touch inventory. Remove the catalog
entry and the inner join retracts the row. Restore both files afterward.

Here `inventory` supplies products with `warehouse`, and `catalog`
supplies warehouses with `code` and `name`. Connect both sources to the
query's `in` port. They contribute elements to one query graph; they are not
two previously computed result sets.

If the sources do not publish relationship elements, declare a synthetic join:

<!-- illustration: synthetic-join -->
```rust
use drasi_lib::config::{QueryJoinConfig, QueryJoinKeyConfig};

let execution = QueryExecutionSettings {
    joins: vec![QueryJoinConfig {
        id: "STORED_IN".into(),
        keys: vec![
            QueryJoinKeyConfig {
                label: "Product".into(),
                property: "warehouse".into(),
            },
            QueryJoinKeyConfig {
                label: "Warehouse".into(),
                property: "code".into(),
            },
        ],
    }],
    ..Default::default()
};
```

The corresponding query is:

```cypher
MATCH (p:Product)-[:STORED_IN]->(w:Warehouse)
WHERE p.quantity < p.minimum
RETURN p.sku AS sku, p.quantity AS quantity, w.name AS warehouse
```

Pass these execution settings to `PluginQuery::new`; the query factory
receives them as its `execution` configuration. The join is maintained when
either side changes.

The join declaration describes a relationship between equal key values. It does
not make keys unique or repair inconsistent identifiers. Prefer explicit
relationship records when the relationship has its own properties or business
lifecycle.

Adding a source name to configuration alone does not connect it to a
query. Data routing still belongs to the graph. Later, `QueryExecutionSettings`
also selects source-specific middleware; those settings do not create data
edges.

#### Ask questions about time

Stockroom can wait until a product has remained below minimum for five seconds:

```sh
cargo run --locked -- sustained
```

Begin with quantity 8, lower it to 3, and save. Leave the file alone: after
five seconds the application emits a low-stock result. Restocking retracts
it. Try restocking before five seconds elapse; that short-lived shortage
does not become a sustained alert.

```cypher
MATCH (p:Product)
WHERE drasi.trueFor(p.quantity < p.minimum, duration({ seconds: 5 }))
RETURN p.sku AS sku
```

The query schedules reevaluation. It does not need another inventory update
or a periodic application task to wake it.

**Optional time-function catalogue.** The `trueFor` exercise above is complete.
For other conditions, `drasi.trueLater`
schedules a future condition; `drasi.trueNowOrLater` permits an immediate match
when appropriate; `drasi.trueUntil` supports expiry. These are distinct
policies, not alternative names for one timer. The
[heartbeat query examples](../../../shared-tests/src/use_cases/sensor_heartbeat/queries.rs)
show their time arguments in context.

**Recovery preview (Chapters 10 and 14).** Scheduled work shares the query's state
and publication boundary. In a durable
query, removing a due notification, reevaluating it, and saving its output
belong to the transaction. A scheduling hint is not itself a completed timer,
and it must not advance a real source's checkpoint.

#### Compare with previous and historical values

These optional function families are not required by the Stockroom progression.
`drasi.previousValue` and `drasi.previousDistinctValue` compare with preceding
values; `drasi.slidingWindow` supports rolling calculations. Historical element
versions are a different facility:

```cypher
MATCH (p:Product)
WITH p, drasi.getVersionByTimestamp(p, p.observed_at - 1) AS previous
RETURN p.sku AS sku, previous.quantity AS previous_quantity
```

Here `observed_at` is a supplied integer millisecond property.
`drasi.getVersionsByTimeRange` retrieves versions over an interval.
Version access requires an archive-enabled state store; Chapter 10 shows
where to select that capability.

An archive contains versions Drasi received. It does not import the source
database's earlier history, and an in-memory archive does not survive process
loss. Saving historical versions and saving future scheduled work are separate
requirements.

For supported clauses, value types, and function families, use
[Appendix C](#appendix-c-query-language-essentials). The
[query examples](../../../shared-tests/src/use_cases) provide executable
cases for more involved expressions. Keep parser
choice, query text, joins, and middleware together when versioning an
application: all can change the meaning of saved query state.

**Summary.** Queries describe maintained answers over connected source data.
Joins, aggregation, and temporal conditions belong in that calculation; sorting
a display and performing business effects belong outside it. The next chapter
turns answer differences into a correct application view.

### 4. Maintain an application view

The application must distinguish two equal-looking rows, retract results that
stop matching, and avoid confusing a current snapshot with a live
subscription. Stockroom's in-memory result view is enough for a disposable
display, provided those rules are explicit. At the end of this chapter you
will have a keyed view that follows the query exactly, a reaction that acts on
each change, and tests that check both.

#### Choose the reaction for the job

Choose a starting-state and completion contract before choosing an API:

| Need | Interface | Starting state and failure policy |
|---|---|---|
| Observe future query changes | A callback or channel reaction connected to the query | No current-state load unless the application reaction declares a snapshot input; a volatile channel needs an explicit gap policy |
| Display current contents and then follow changes | An application reaction with a snapshot input | Its inputs' current contents at every start, then their changes |
| Restore a materialized view at every start | An application reaction with a snapshot input | The reaction receives its inputs' current contents at every start, then their changes; Chapter 12 |
| Finish local durable work or a remote business effect | `DeliveryRunner` and the appropriate handler | Per-operation completion; remote effects additionally need destination idempotency/confirmation; Chapter 13 |

The first Stockroom starts its reaction before sending file data, so its
live-only view sees the initial inserts. A reaction added later receives the
current answer only when it declares a snapshot input.

#### Use the application callback

For in-process reactions, the library already supplies an application reaction.
Run:

```sh
cargo run --locked --features callbacks -- callback
```

Lower a product's quantity and save. The callback prints
`callback: [{"quantity":3,"sku":"bolts"}]`. It receives the input envelope,
updates the view, and completes directly in the graph's owned task.

`ResultView` is the small keyed result cache explained
[later in this chapter](#stockroom-result-view). Here the callback uses its
`apply` and `rows` methods to update and display that cache:

<!-- excerpt: stockroom/src/main.rs#application-callback -->
```rust
fn application_callback(view: watch::Sender<ResultView>) -> anyhow::Result<Box<dyn Reaction>> {
    use drasi_lib::application::ApplicationReaction;
    let reaction = ApplicationReaction::callback(
        component_id(759),
        QueryChangeCodec::schema().descriptor().clone(),
        move |input: InputEnvelope| {
            let view = view.clone();
            async move {
                let mut next = view.borrow().clone();
                next.apply(&input.envelope)
                    .map_err(DeliveryFailure::permanent)?;
                let message = format!("callback: {}\n", serde_json::to_string(&next.rows())?);
                let mut output = tokio::io::stdout();
                output.write_all(message.as_bytes()).await?;
                output.flush().await?;
                view.send_replace(next);
                Ok(())
            }
        },
    )?;
    Ok(Box::new(reaction))
}
```

`ApplicationReaction::callback` reports Handled after the callback future
finishes. If the future returns an error, the graph treats it as a delivery
failure. `apply` fails only when the change itself cannot be read, and calling
again with the same change would fail the same way, so the callback marks that
error permanent with `DeliveryFailure::permanent`. Any other error, such as a
failed write to standard output, is transient: the graph keeps the change and
calls the callback again with the same envelope after a short delay. A callback
can therefore run more than once for one change. This one is safe to repeat
because each attempt starts from the published view and publishes only after
printing. Chapter 5 explains [delivery failures](#handle-delivery-failures) in
full.

`ApplicationReaction::channel` instead returns a bounded
`mpsc::Receiver<InputEnvelope>` for an application-owned receiving loop and reports
Accepted when the message enters that channel. Choose the channel when your
application needs to control its receiving loop; choose a callback for a direct
asynchronous action. Both are built into DrasiLib as
`drasi_lib::application::ApplicationReaction`; it is a graph reaction, not a plugin.

The channel alternative uses the same declared schema:

<!-- illustration: application-channel -->
```rust
use drasi_lib::application::ApplicationReaction;

let (reaction, mut receiver) = ApplicationReaction::channel(
    component_id(759),
    QueryChangeCodec::schema().descriptor().clone(),
    NonZeroUsize::new(64).expect("positive capacity"),
)?;
```

Connect `reaction.input()` to the query output and add `reaction` to the batch.
Your receiving loop awaits `receiver.recv()` and owns completion of any work
performed after receiving the envelope.

#### Act on each change

Run `cargo run --locked -- reorders` and repeat the quantity changes.
This mode maintains a local set of pending reorders as well as printing the
view. Entering low stock creates a reorder, a changed quantity revises it,
and leaving low stock cancels it:

```text
reorder created: {"quantity":3,"sku":"bolts"}
reorder revised: {"quantity":3,"sku":"bolts"} -> {"quantity":2,"sku":"bolts"}
reorder cancelled: {"quantity":2,"sku":"bolts"}
```

`reorder_messages` handles `ChangeOperation::Added`, `Updated`, and `Deleted`.
For an update, it decodes both `before` and `after`; for a deletion, it uses
the before image or the row retained under the same identity. That is how
the application can cancel an order even when the deleted input carries no
properties.

These are **local, volatile reorders**, not purchases sent to a supplier.
Chapter 13 adds durable completion and explains the additional destination
contract needed for remote effects.

#### Receive query output

The query emits ordinary graph-change records: each result row is a node in the
query's own output namespace, not one of the source graph's elements. Its
properties are the `RETURN` aliases. `QueryChangeCodec::schema()` is the same
schema as `GraphChangeCodec::schema()`, so a reaction that handles graph changes
can receive it. Stockroom's custom `Alerts` reaction demonstrates the underlying
trait:

<!-- excerpt: stockroom/src/main.rs#alert-reaction -->
```rust
#[async_trait]
impl Reaction for Alerts {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        // A change this reaction cannot read fails the same way on every retry,
        // so it is permanent. Output errors stay transient and are retried.
        let (view, message) = self.render(&input).map_err(DeliveryFailure::permanent)?;
        if self.display {
            self.output.write_all(message.as_bytes()).await?;
            self.output.flush().await?;
        }
        self.view.send_replace(view);
        Ok(())
    }
}
```

`handle` renders the change into the keyed view described below and a display
message, writes and flushes the message, and then publishes the new view. The
[complete implementation](stockroom/src/main.rs) of `render` also contains the
reorder and audit branches introduced in Chapter 5. Rendering fails only when
the change cannot be read, so `handle` marks that failure permanent; a failed
write stays transient and is retried, as in the callback above.

`Handled` means this reaction finished its declared work: updating and printing a
volatile view. It does not mean the rows were saved to disk or a replenishment
order was placed. A reaction that merely queues work for another worker must report
`Accepted` instead. Completion is about the promised work, not just successful
receipt.

The reaction publishes the completed view through a Tokio watch channel so other
application code can observe its current state. Watch notifications can coalesce;
they are not a retained stream of every result change. Terminal writes use
`AsyncWriteExt` and are flushed before the new view is published.

#### Key the view by record identity

Two result rows can have identical values. Do not use JSON equality as their
identity, and do not derive identity from a field that may change. A result row
is a node whose `RecordId` combines the query output's dataset namespace with an
opaque row identity the query supplies. The identity bytes are not a column and
should not be parsed; treat the `RecordId` as the key. Two rows with equal values
therefore stay separate rows, and the namespace keeps two outputs from colliding.

The companion stores:

<a id="stockroom-result-view"></a>

<!-- excerpt: stockroom/src/main.rs#view-shape -->
```rust
#[derive(Clone, Default)]
struct ResultView(HashMap<RecordId, serde_json::Value>);
```

Its update method is:

Query result additions contain full result-node images. Query updates use
**Replace**, with a full new row and an optional before image; deletions carry
the row identity. Therefore this query-specific view can assign `after` directly.
It is **not** a general materializer for source patches: those must merge fields
and apply explicit property removals as described in Chapter 2.

<!-- excerpt: stockroom/src/main.rs#view-methods -->
```rust
impl ResultView {
    fn apply(&mut self, envelope: &ChangeEnvelope) -> anyhow::Result<()> {
        ensure!(
            !QueryChangeCodec::is_snapshot(envelope)
                && !QueryChangeCodec::is_progress_only(envelope),
            "this live-only view requires a coordinated recovery owner for resets"
        );
        // Publish the batch only after every row has decoded successfully.
        let mut next = self.0.clone();
        for operation in envelope.changes().operations() {
            match operation {
                ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                    let row = QueryChangeCodec::decode_row(after)?;
                    next.insert(
                        after.identity().clone(),
                        QueryChangeCodec::row_values_to_json(&row.values),
                    );
                }
                ChangeOperation::Deleted { identity, .. } => {
                    next.remove(identity.identity());
                }
            }
        }
        self.0 = next;
        Ok(())
    }

    fn rows(&self) -> Vec<serde_json::Value> {
        let mut rows = self.0.values().cloned().collect::<Vec<_>>();
        rows.sort_by_cached_key(serde_json::Value::to_string);
        rows
    }
}
```

The temporary map prevents a decode failure midway through an envelope from
publishing a partial batch. It is suitable for this small view. A large view
should use an appropriate transactional or staged update mechanism rather than
copying its entire state for every change.

The delete path needs only identity. The update path uses the new row rather
than applying an assumed numeric increment. Aggregation updates additionally
carry row-kind information (`QueryRowKind::Aggregation`, with grouping keys and
default-value flags) in the envelope's query projection, available from
`QueryChangeCodec::projection`; it is not stored in the node. Preserve it when
implementing logic that depends on how the aggregate changed.

`decode_row` yields a `DecodedQueryRow`: typed `VariableValue` values keyed by
`RETURN` alias, the node's dataset and label, and its opaque identity. Some
identities can also expose an evaluator signature; application code should retain
the complete `RecordId`, not parse or reconstruct it from that implementation detail.
`DecodedQueryRow` does not contain a query
ID or row kind; those belong to the envelope. `row_values_to_json` is useful for
a JSON presentation. Keep the typed values when business logic depends on
temporal types, element references, or distinctions a JSON projection cannot
adequately represent.

The query's logical sequence counts output emissions, not products, source
events, or individual operations. A query that publishes retained output again
after a restart uses a fresh transport sequence and keeps the logical query
sequence. Use
`QueryChangeCodec::query_sequence`, `query_generation`, and `metadata` instead
of inferring those identities from unrelated fields.

#### Consume live output asynchronously

Run `cargo run --locked -- stream`. Save a low-stock edit and see a logical
query sequence and operation count. The application is reading query envelopes
asynchronously rather than polling snapshots.

Query results leave DrasiLib only through a reaction. Construction adds a
`live-results` reaction that forwards each query output it receives to a Tokio
broadcast channel, and connects the query's output to `live-results/in`:

<!-- illustration: live-results -->
```rust
let (events, mut receiver) = broadcast::channel(64);
let live = LiveResults {
    descriptor: descriptor(
        component_id(761),
        &[("in", PortDirection::Input, QueryChangeCodec::schema().descriptor().clone())],
    )?,
    events,
};
```

Await `receiver.recv()` in the application's event loop. Each returned
`ChangeEnvelope` supports the same before/after decoding used for reorders.

The broadcast channel holds up to 64 envelopes. It applies no backpressure: a
receiver that falls further behind receives `RecvError::Lagged` and has missed
changes. Stockroom's stream lesson then stops with
`live result stream closed or lagged; rebuild the view`; a long-lived viewer
rebuilds from a reaction with a snapshot input instead. A broadcast receiver is
not durable delivery progress.

#### Test your application

Run tests from **your copied Stockroom project**:

```sh
cargo test --locked
cargo test --locked joined_view_changes
cargo test --locked live_stream
```

The tests write to temporary inventory/catalog files and use `watch::wait_for`
with a deadline to await the expected answer. They test additions, updates,
retractions, equal-valued rows with different identities, malformed input,
and both current-thread and multi-threaded executors.
The sustained-condition test waits for a real scheduled result without another
input edit. A fixed sleep followed by an unchecked read is not an equivalent test.

For applications using builder-declared queries, the optional `test-support`
feature provides `QueryTestControl`. Attach it before building with
`with_query_test_control_by_name`, passing a `ComponentName` and a cloned
control. After the query has applied your input, `advance_to` moves its test
clock forward and waits for due work and immediate output delivery;
`wake` checks due work without advancing time. This avoids wall-clock sleeps
in timer tests. It does not wait for downstream business effects or change
logical event timestamps. Stockroom's direct-constructor lesson uses the real
clock; the [query-control tests](../../tests/queries/query_test_control.rs) show the
builder-based alternative.

**Try it.** Add a regression test for two low-stock products, then restock one.
Assert both the remaining view and the cancellation identity.

**Summary.** A result view is keyed state, not a list of notifications.
Use row identity, apply additions, before/after updates and deletions,
and test both your current view and per-change actions. A connected reaction
provides an asynchronous live stream; a snapshot input adds the starting point.

## Part II - Compose and operate

### 5. Compose a processing pipeline

Connect Stockroom to external producers and subscribers using plugins, and see
what happens when a destination fails. Then add a processing step before the
query, declare what each component guarantees so the graph can check
connections, normalize real input, expand records, and perform work that is
not itself a query. At the end of this chapter Stockroom will take input over
HTTP, notify a webhook, check every connection before data flows, and chain
one query from another.

#### Connect existing plugins

First replace the file source with a packaged HTTP source and add a
packaged SSE reaction. An external producer submits inventory changes, and an
external client receives result differences. Stockroom supplies configuration
and connections, not an HTTP server implementation.

From your `drasi-core` checkout, build just those two plugin libraries:

```sh
cargo build --locked -p drasi-source-http -p drasi-reaction-sse --features dynamic-plugin
```

Return to your copied Stockroom project and run:

```sh
cargo run --locked --features plugins -- plugins ../drasi-core/target/debug
```

The first `plugins` selects Stockroom's lesson; the directory argument is the
directory of libraries you just built and trust. The code selects the platform's
`.dylib`, `.so`, or `.dll` filenames. It loads only those two explicit packages.
If Cargo uses a custom target directory, pass that directory's `debug` folder.
Optional HTTP and SSE port arguments follow the directory; for example,
`plugins ../drasi-core/target/debug 9084 9085` uses those two ports instead.

Wait for:

```text
Ready: HTTP input at 127.0.0.1:9080; SSE output at 127.0.0.1:9081/events.
```

In a second terminal, start the SSE client before sending data:

```sh
curl -N http://127.0.0.1:9081/events
```

In a third terminal, from your copied Stockroom directory:

```sh
curl --fail-with-body -H "Content-Type: application/json" --data-binary @http-insert.json http://127.0.0.1:9080/sources/00000000-0000-0000-0000-0000000002f6/events
curl --fail-with-body -H "Content-Type: application/json" --data-binary @http-restock.json http://127.0.0.1:9080/sources/00000000-0000-0000-0000-0000000002f6/events
```

The source path uses the starter's `inventory` component UUID, not its name.

Use `curl.exe` in Windows PowerShell. The supplied JSON requests insert the
product at quantity 3 and update it to 8. Each SSE data message contains
`output` (the alias, component and port of the producing output), `sequence`,
`publishedAt` (the reaction's own clock) and a `changes` array. Each change states its
`operation`, a canonical `identity`, and only the images the record carries. The
first request produces an `ADD` with `after`; a `REPLACE` carries the changed
row as `after` plus its `before`; the removal is a `DELETE` with `before`. There
is no query ID or row signature, so the same shape serves a source or a
continuous model too. Heartbeat frames are transport liveness messages, not
inventory changes.

The HTTP response confirms volatile ingress acceptance. The SSE reaction is also
volatile and **Accepted**: a disconnected browser receives no retained history,
and its receipt is not a supplier's completed action. Keep the endpoints local
for the exercise; deploy authentication/TLS before exposing private data.
Stop both curl and Stockroom with Ctrl-C when finished.

The source response's phrase `events processed successfully` and its
`events_processed` field refer to ingress acceptance. They do not confirm query
completion or downstream handling.

The implementation in [network.rs](stockroom/src/network.rs) follows one
path:

```text
trusted library -> plugin factory -> validated specification -> ComponentBatch
```

The **Host SDK** (`drasi-host-sdk`) is the library a host application uses to
load plugins and give them the services they need.
`drasi_host_sdk::plugins::load` loads a trusted plugin library and supplies its
factories. A factory's
`specification` method validates configuration and supplies the component's
ports and schemas. Stockroom connects the source's graph-change output to the
query, then fans the query's output out to its local view and the SSE reaction.

**Try it.** Inspect `http-insert.json`, change its ID and SKU to a second
product, and submit it. Verify that restocking one product retracts only
that product's result.

The HTTP lesson receives changes another application supplies. Database
change-data-capture (CDC) sources instead detect committed database changes.
SQLite captures writes through its source-owned connection; PostgreSQL and MySQL
use replication protocols. These are different capture boundaries, not
interchangeable SQL APIs. [Chapter 9](#9-connect-external-systems) follows a
PostgreSQL table, and Part III writes through the SQLite source's REST API.
The plugin catalogue lists each database's
[setup and qualification](../../../docs/reference/plugins.md#database-setup)
and what each source
[completes and recovers](../../../docs/reference/plugins.md#completion-and-recovery).

#### Send changes to a webhook

The HTTP reaction supplies the outgoing integration. Build it from `drasi-core`:

```sh
cargo build --locked -p drasi-reaction-http --features dynamic-plugin
```

For a local observation endpoint, run the included receiver from your copied
Stockroom directory in a separate terminal:

```sh
python3 webhook_receiver.py
```

This optional receiver needs Python 3; on Windows use `py -3`. It prints each
request's delivery ID and JSON body and replies with HTTP 200. You can use your
own existing webhook endpoint instead.

With the original inventory at quantity 8, run:

```sh
cargo run --locked --features plugins -- webhook ../drasi-core/target/debug http://127.0.0.1:9082/reorders
```

After `Connected live webhook destination` appears, lower the quantity and save.
The receiver prints the query-result addition. Restocking produces its deletion.
The application configured a reaction; it did not implement HTTP delivery.
Webhook payloads identify the `operation`, the producing `output`, the element
`identity` and the `sequence`. An addition has `after`, a deletion has `before`,
and a replacement has both.

Before each payload, the receiver prints the request's `x-drasi-delivery-id`
header, the delivery's stable identity:

```text
delivery 00000000-0000-0000-0000-0000000002f5/out/1797184778564272/1.0
```

It reads `{component}/{port}/{incarnation}/{sequence}.{ordinal}`: the query's
ID and output port, the output's incarnation, and the change's sequence and
position within its change set. A retried or replayed request carries the same
ID, so a receiver can recognize a repeat.

**Try it.** Note the incarnation, the long number in the middle. Stop Stockroom
with Ctrl-C, start it again with the same command, and restock the product.
The query is an in-memory object, so the new process begins a new numbering of
its output. The deletion carries a higher incarnation, the time the new
numbering began, and a low sequence again; here it is 2, because sequence 1 was
the row the new query loaded before the webhook connected:

```text
delivery 00000000-0000-0000-0000-0000000002f5/out/1797184812149733/2.0
```

A receiver that orders deliveries by incarnation and then sequence still places
it after everything the first run sent.
[Declare what a component guarantees](#declare-what-a-component-guarantees),
later in this chapter, explains incarnations.

The receiver's HTTP 200 acknowledges receipt and printing, not a durable
purchase. For external business effects, use the completion and idempotency
contract in Chapter 13.

[network.rs](stockroom/src/network.rs) configures the reaction with two delivery
settings:

```json
{ "timeoutMs": 5000, "onPermanentFailure": "stall" }
```

`timeoutMs` bounds each request. The reaction makes one attempt per delivery
and reports a failure to the graph, which decides when to try again.
`onPermanentFailure` decides what happens to a change the destination will
never accept.

**Try it.** Make a delivery fail and recover:

1. Stop the receiver with Ctrl-C, change quantity from 8 to 3, and save.
   Stockroom keeps running and prints a notice:

   ```text
   component 'webhook' is retrying: error 3: HTTP delivery failed: transient delivery failure: error sending request: client error (Connect): tcp connect error: Connection refused (os error 61)
   ```

   The end of the message comes from your operating system and varies. The
   graph also logs a warning for each failed attempt, with the delay before
   the next one.
2. Start the receiver again. It prints the held addition within the current
   retry delay (at most 30 seconds), and Stockroom prints
   `component 'webhook' recovered`. The change waited; it was not lost.
3. Stop Stockroom, restore quantity 8, and restart the receiver as
   `python3 webhook_receiver.py --reject`. It now answers every request with
   400 Bad Request. Start Stockroom and lower the quantity again. Retrying
   cannot fix a rejected request, so the reaction stops at that change:

   ```text
   Stockroom: component 'webhook' failed: error 3: HTTP delivery failed: permanent delivery failure: HTTP destination returned status 400 Bad Request: rejected by --reject
   ```

   Stockroom shuts down and exits with a failing status.

If you press Ctrl-C while the webhook is retrying, the retry delay ends at once;
a request already in progress may take up to its five-second timeout. Shutdown
then reports the last delivery error, because one change was never delivered. The next section explains the rules behind these outcomes.

#### Handle delivery failures

When a reaction's `handle` method returns an error, the graph looks for a
`DeliveryFailure` in the error's chain to decide what happens next:

| `handle` returns | The graph |
|---|---|
| `DeliveryFailure::transient(error)`, or an error with no `DeliveryFailure` | Keeps the input and calls `handle` again with the same input. The delay starts near 200 ms and doubles with each attempt, up to 30 s, with random jitter |
| `DeliveryFailure::transient_after(error, delay)` | Retries the same way, waiting at least `delay` (at most 10 minutes); use it for a destination's `Retry-After` |
| `DeliveryFailure::permanent(error)` | Applies the reaction's permanent-failure policy |

A transient failure never skips an input; the graph retries until the
destination accepts it. Meanwhile the reaction stays `Running`, its health is
`Degraded`, and its observed failure is the latest error, marked as a retryable
processing failure. A successful delivery clears it. Those are the states
Stockroom reports as `is retrying` and `recovered`;
[Chapter 8](#start-with-state-then-inspect-history) shows how it watches them.
Pausing or stopping the reaction ends the wait at once without acknowledging the
input.

A permanent failure means this input can never be delivered, for example
because the destination rejects its content. The reaction's description, which
[Declare what a component guarantees](#declare-what-a-component-guarantees)
covers later in this chapter, declares what the graph does next:

| Policy | The graph |
|---|---|
| `PermanentFailurePolicy::Stall` (the default) | Stops at that input: the reaction fails with a terminal processing failure and delivers nothing after it |
| `PermanentFailurePolicy::Skip` | Logs the failure, acknowledges the input without delivering it, counts it in `ObservedComponent::skipped_inputs`, and continues |

A reaction declares Skip with `ComponentDescription::with_permanent_failure`; the
HTTP reaction exposes the same choice as `onPermanentFailure`. Choose Skip
only when losing that change is acceptable and someone watches the count.
Stall keeps every later change waiting until the problem is fixed.

A panic, an interrupted activation, or a terminal or unsupported
`LifecycleError` ([Chapter 7](#follow-an-object-from-creation-to-disposal)) from
`handle` fails the reaction regardless of delivery class, because that activation
can no longer deliver anything.

Classify a failure where you understand it. Stockroom's `Alerts` reaction and
callback mark a change they cannot read as permanent and leave output errors
transient ([Chapter 4](#4-maintain-an-application-view)). The HTTP reaction treats
connection failures, timeouts and 5xx, 408, 409, 425 and 429 responses as
transient and other error statuses as permanent; see its
[delivery-failure reference](../../../components/reactions/http/CONFIGURATION.md#delivery-failures).
A retried input may already be partly delivered, so make destination writes
idempotent; Chapter 13 shows how.

#### Add the audit step

Stop Stockroom with Ctrl-C, restore the original inventory with quantity 8,
and restart your copied project in audit mode:

```sh
cargo run --locked -- audit
```

Change quantity to 3 and save. The answer is unchanged, but the reaction also
reports the annotation it received from an intermediate continuous model:

```text
audit: checked-by=stockroom
low-stock: [{"quantity":3,"sku":"bolts"}]
```

```mermaid
flowchart LR
    Inventory --> Audit
    Audit --> LowStock["low-stock"]
    LowStock --> Alerts
```

The `Audit` component has a graph-change input and output. Its transform method
derives a new envelope, assigns its own output stream and sequence, and appends
context:

<!-- excerpt: stockroom/src/main.rs#audit-transform -->
```rust
#[async_trait]
impl ContinuousModel for Audit {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        self.sequence = self.sequence.checked_add(1).context("sequence exhausted")?;
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            StreamId::try_new("audit/out")?,
            self.sequence,
        )?;
        envelope.append_annotation(ContextEntry::try_new(
            self.descriptor.id().clone(),
            "checked-by",
            ContextValue::String("stockroom".into()),
        )?)?;
        Ok(vec![OutputEnvelope {
            execution_context: input.execution_context,
            port: PortId::try_new("out")?,
            envelope,
        }])
    }
}
```

This is the companion's complete `ContinuousModel` implementation for `Audit`.
The original graph records keep their identities. The new envelope has the
continuous model's emission identity and retains input context and lineage.
Appending an annotation affects this branch, not a sibling's envelope.
Repeated annotation keys are history entries, not assignments that overwrite
old entries.

Every component also implements `Component`, which supplies its
description, its descriptor and its lifecycle hooks. `Audit` opens nothing and
runs no work of its own, so a macro writes its hooks:

<!-- excerpt: stockroom/src/main.rs#audit-component -->
```rust
#[async_trait]
impl Component for Audit {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    drasi_lib::passive_component_lifecycle!();
}
```

Its description declares no relational fact, and it keeps the default
`claims()`, which claims nothing: its progress lives in memory and its output
carries no producer identity of its own. [Declare what a component
guarantees](#declare-what-a-component-guarantees) explains claims. Chapter 7
explains the six hooks and when to write them yourself.

The batch replaces `inventory -> low-stock` with two edges, adds the continuous model,
and binds `audit/out`. It also verifies that the annotation reaches the query's
output. This is ordinary composition within the same `DrasiLib`, not a nested
runtime.

The annotation is not a durable audit record. This component has volatile
sequence state and does not claim a recovery contract. A durable audit trail
needs storage and a defined completion boundary.

#### Use component roles deliberately

The graph supports five kinds of work, the five execution roles of
`ComponentRole`:

| Role | Processing contract |
|---|---|
| Source | `Source` produces envelopes |
| Continuous model | `ContinuousModel` consumes an envelope and produces zero or more outputs |
| Reaction | `Reaction` accepts or handles input without data outputs |
| Service | `Service` runs an activity with no data ports |
| Bootstrap provider | `BootstrapProvider` serves snapshots on bootstrap outputs and has no data ports; see [Chapter 11](#connect-a-bootstrap-provider) |

A query is a continuous model that maintains results: its descriptor names its
semantic kind, `ContinuousQuery`, which is not another role. All roles
implement `Component` for description and lifecycle. Several complete pipelines can coexist in one instance. A pipeline can also
contain no query at all: normalization, routing, and custom calculations do
not require inventing query text.

Connections must agree on the **complete schema descriptor**, including
version, encoding, and definition. Stockroom's sources, middleware, and queries publish
the standard graph-change schema, and a query's result rows are ordinary nodes,
so their ordinary data can share graph-change inputs without format conversion.
The receiver must also support the event protocol: a graph schema does not
authorize scheduling controls or snapshot/progress recovery frames everywhere.

| Subscriber | Accepted contract |
|---|---|
| Reaction | Standard graph changes from any source, continuous model or query bound to it; no query projection required |
| Query input | Graph-change data, plus separately configured initialization/transaction protocols when requested |

A custom schema connects directly to ports declaring the same complete schema,
provided both factories explicitly implement it. A multi-format factory can select
one supported format with a `ports` override, resolved before construction; see
[Choosing a port format](../../../docs/reference/schemas-ports-pipes.md#choosing-a-port-format).
Custom records need an intentional conversion into graph changes before a query
can read them.

#### Declare what a component guarantees

Every component declares what it guarantees as **claims**: capabilities it
*provides* and capabilities it *requires*, each at a site of the component
(the component itself, one of its ports, or a resource slot). `Component::claims`
returns them; `Component::description` returns the relational facts that are not
capabilities, such as a reaction's permanent-failure policy or a bootstrap
pairing. The graph matches claims to check each connection before any data
flows. An `InstanceDeclaration` holds both, so one function can serve a component
and its factory. Stockroom's file source declares:

<!-- excerpt: stockroom/src/main.rs#file-description -->
```rust
fn file_source_declaration() -> InstanceDeclaration {
    // Comparison state lives in memory, and outputs carry no producer identity
    // of their own, so the file source claims nothing.
    InstanceDeclaration::undeclared()
}
```

The capabilities that decide whether an edge can carry data are:

| Capability | Claimed at | Meaning |
|---|---|---|
| `persistence` | The component | Its own progress survives a restart |
| `outputIdentity(volatile)` or `outputIdentity(durable)` | An output | The output publishes under a producer identity; a durable one also survives a restart |
| `replay` | An output | The output can resend from a committed position |
| `restartableOutput` | An output | After a restart, a subscriber that kept its position gets exactly what follows it |
| `startingState` | An output | The output can give a new subscriber its current contents |
| `exactlyOnceDelivery` | An input | The input keys delivery on the producer's identity and position |
| `outputIdentity(volatile)` | An input | The input keys at-least-once delivery on the producer's identity |

`InstanceDeclaration::undeclared()` claims nothing; `.providing(claim)` and
`.requiring(claim)` add claims, and `.providing_on_outputs(descriptor, ...)` and
`.requiring_on_inputs(descriptor, ...)` add one at every data port.

A **producer identity** names the stream an output publishes, so that a
subscriber can key what it has received on it. A durable identity, and positions
within its stream, survive a restart; a volatile identity changes each time
the producer is constructed. Each identity carries an **incarnation**: a `u64`
the graph assigns when a numbering of the output begins. It is the time in
microseconds since the Unix epoch, or one above the highest incarnation recorded
for that output (by a persistent channel it writes to, or earlier in the
process) when the clock is not ahead of it. Components never choose one. A
producer that restarts with fresh numbering, such as an in-memory continuous
model, begins a new incarnation and numbers its changes from the start again.
Subscribers order each producer's changes by incarnation, then sequence, so a
restarted producer's first change follows everything its earlier incarnation
sent. A lower incarnation from a running producer means its clock went back,
and its subscriber refuses the change instead of reordering it. A durable
output keeps its incarnation with its data. The
file source and `Audit` attach no producer progress to what they publish, so
they claim no identity; a component that does, such as middleware, provides
`outputIdentity(volatile)` or `outputIdentity(durable)`. A durable identity
also provides the volatile one, and requires the component to provide
`persistence`. Queries provide identities that follow their index storage: an
in-memory query's outputs are volatile and a RocksDB query's outputs are durable
(Chapter 10).

The graph checks each data edge when it binds it:

| The subscriber's input requires | The producer's output must provide |
|---|---|
| Nothing | Anything |
| `outputIdentity(volatile)` | A volatile or durable identity |
| `restartableOutput` | `restartableOutput`, or a connection that provides `persistence`, such as a persistent QoS channel ([Chapter 6](#select-a-transport-policy)), a journal that keeps what the producer sent |
| `exactlyOnceDelivery` | A durable identity, and `replay`, by the output itself or by a replaying pipe between them |

The connection counts as well as the producer. A persistent query requires
`restartableOutput` of each producer it reads, because it resumes from the
input position it committed. An in-memory continuous model cannot provide it,
but its output can still feed a persistent query through a persistent QoS
channel: after a restart the query resumes from the channel, which kept what
the producer sent.

Stockroom's `Alerts` view keeps its rows in memory and does not key its input
on the producer:

<!-- excerpt: stockroom/src/main.rs#alert-description -->
```rust
fn alert_declaration() -> InstanceDeclaration {
    // The view lives in memory, so it provides no `persistence`. Its input
    // accepts changes from any producer: it does not key delivery on the
    // producer's identity, so it requires nothing of the producer.
    InstanceDeclaration::undeclared()
}
```

An incompatible edge never carries data. The graph marks the edge failed, and
the subscribing component fails with a terminal error that names the guarantee
its input needs; `start` reports it.

**Try it.** In `alert_declaration`, append
`.requiring(Claim::any_input(Capability::ExactlyOnceDelivery))` to
`InstanceDeclaration::undeclared()` and run `cargo run --locked`. Stockroom stops
before any data flows:

```text
Starting Stockroom for low-stock. Press Ctrl-C to stop.
Stockroom: component 'alerts' failed: the input requires `outputIdentity(durable)` of the producer's output, which provides `outputIdentity(volatile)` …
```

The message ends with a short bracketed code naming the rule in the library's
source. Depending on timing, the failure reaches `start` first, and Stockroom
prints the start report instead: `Stockroom: start Stockroom: components: …`,
with the same cause or with only each component's state. Chapter 8 shows how to
[inspect the failed component](#start-with-state-then-inspect-history).

The in-memory query's output identity is volatile, which cannot support
exactly-once delivery. Require
`Capability::OutputIdentity(IdentityGrade::Volatile)` instead and Stockroom
starts, because a volatile identity is enough for at-least-once. Remove the
requirement when you finish. Chapter 13's durable reorder reaction requires
`exactlyOnceDelivery` and reads a durable query's output, so its edge is
accepted.

A component that claims nothing provides nothing, so its outputs satisfy no
keyed input, and requires nothing, so its inputs are unkeyed;
`ComponentDescription::undeclared()` declares no relational fact, so a reaction
uses the Stall policy. Claiming real capabilities lets the graph reject a wrong
connection before it loses data. A reaction can also declare its
permanent-failure policy, as described in
[Handle delivery failures](#handle-delivery-failures). The graph checks each
edge when it binds, so changing what a component guarantees means replacing the
component (Chapter 18). A factory's `declare` method must return the same claims
as the components it creates (Chapter 16). The
[capability module](../../../components/contracts/src/component/capability.rs)
lists every capability, and the
[description module](../../../components/contracts/src/component/description.rs)
documents the relational facts.

#### Chain maintained outputs

With a first query that returns a `total` alias,
a second query can read it as:

```cypher
MATCH (r:Result)
RETURN r.total AS total
```

The batch connects `first/out` to `second/in` like any other edge. `Result`
is the default label of a result node; the properties are the first query's
`RETURN` aliases. When the first query's answer is corrected, the second query
updates too, even if the correction carries an older business time, because the
query stream is ordered by its producer's output sequence rather than by the
clock. Use one query with `WITH` when that is enough; chain when the maintained
intermediate answer is itself useful.

**A live edge does not load existing state.** Query output contains changes,
not repeated full snapshots. Select the starting-state contract deliberately:

| Situation | Required starting boundary |
|---|---|
| Both explicit queries start empty, before any input | Connect and ready the downstream path before sending initial changes |
| Attach downstream after upstream already has rows | Bind live input before capturing a real snapshot; install the snapshot and skip buffered changes it covers |
| Reopen a volatile downstream query | Refresh its input view, including removals that happened while it was stopped |
| Resume a persistent downstream query | Validate the saved producer identity and replay after its committed cursor; do not substitute a new scan silently |
| Intentionally consume only future changes | Explicitly disable bootstrap for that input; do not treat missing snapshot support as an empty source |

In an explicit `ComponentBatch`, a data edge establishes transport only.
To start from the upstream's current answer, also connect `upstream.snapshot` to
`downstream.bootstrap`, or attach a query-scoped provider;
[Chapter 11](#choose-where-a-querys-initial-data-comes-from) explains both.

The query builder makes both connections for you. Stockroom's `chain` lesson
adds a second query, `low-stock-count`, while `low-stock` is already running:

<!-- excerpt: stockroom/src/main.rs#late-query -->
```rust
async fn add_low_stock_count(
    core: &DrasiLib,
    bootstrap: bool,
) -> anyhow::Result<watch::Receiver<ResultView>> {
    // `add_continuous_model` constructs queries with the instance's registered query factory.
    core.register_query_factory(query_factory()?)?;
    let name = ComponentName::try_new("low-stock-count")?;
    let query = core
        .add_continuous_model_with_handle(
            drasi_lib::Query::cypher(name.clone())
                .query("MATCH (r:Result) RETURN count(r) AS items")
                .with_input_by_name(ComponentName::try_new("low-stock")?)
                .enable_bootstrap(bootstrap)
                .build(),
        )
        .await?;
    tokio::time::timeout(Duration::from_secs(10), query.wait_started())
        .await
        .context("wait for query 'low-stock-count' readiness")??;
    // Print the new query's changes, labelled with its name.
    add_display(core, query.id().clone(), "low-stock-count").await
}
```

`add_continuous_model` constructs a query from the `Query` builder with the instance's registered query factory.
Stockroom builds `low-stock` directly, so this lesson registers the reference
factory first. `with_input_by_name` connects `low-stock`'s output to the new
query's input. With bootstrap enabled, it also connects `low-stock`'s
`snapshot` output to the new query's `bootstrap` input. `wait_started` returns
after the new query has loaded that snapshot and is running. `add_display`
then connects another `Alerts` reaction to the new query, which prints each
change to its answer with the label `low-stock-count`.

A query publishes changes to its answer, not the answer it starts with, so
the display prints nothing until the count changes. (A reaction that must show
the current answer as soon as it connects declares a snapshot input;
[Chapter 12](#recover-a-keyed-view-at-every-start) shows how.)

**Try it.** Run `cargo run --locked -- chain`, then lower a quantity below its
minimum and save. As soon as `low-stock` has a row, Stockroom adds the second
query:

```text
low-stock: [{"quantity":3,"sku":"bolts"}]
Added low-stock-count while low-stock had 1 row.
```

Lower the quantity again, to 2. `low-stock` changes its row, but the count
does not change, so only `low-stock` prints. The new query already counted
the row, which it loaded from `low-stock`'s snapshot. Restock the product to 8:

```text
low-stock: []
low-stock-count: [{"items":0}]
```

The count falls from 1 to 0. Stop Stockroom, set the quantity back to 3, and run
`cargo run --locked -- chain --no-bootstrap`. The file holds the low
quantity, so the second query is added right after startup, and this time it
starts empty. Lower the quantity to 2:

```text
low-stock: [{"quantity":2,"sku":"bolts"}]
low-stock-count: [{"items":1}]
```

Without the bootstrap edge, the new query sees only changes made after it
subscribed. It counts the existing row when that row next changes, and never counts
a row that does not change.

This uses the same query implementation as `low-stock`; the builder only
assembles its inputs. `with_input_port_by_name(component, port)` selects an
explicit output. Without a port, resolution uses the factory's declared primary
output or its only output; several outputs without a primary are an error.
YAML/JSON uses `inputs: [low-stock]` or `inputs: [{component: low-stock, port: out}]`;
`sources` and `sourceId` declarations are rejected.

With bootstrap enabled, the upstream query serves its committed results with
their output cursor while the live pipe is already bound, and the downstream
query skips the output that cursor covers. A persistent downstream query
cannot bootstrap from a volatile upstream.

Choose `enable_bootstrap(false)` for future-only input. What a chained
query does after a restart depends on whether it is persistent;
[Chapter 11](#choose-where-a-querys-initial-data-comes-from) explains it once
Part III has introduced persistent queries.

Data connections form a directed acyclic graph. Control relationships, covered
in Chapter 7, carry readiness signals separately from the acyclic data path.

#### Normalize input with middleware

Suppose inventory arrives with a JSON string in `payload`, such as
`"{\"quantity\":3}"`. Keep the low-stock calculation unchanged by normalizing
that property before evaluation.

The starter's optional `payload` field and supplied `encoded-inventory.json`
make this exercise runnable:

```sh
cargo run --locked --features normalize -- normalize
```

The initial raw quantity is 8, but the payload contains quantity 3. The result
is low stock because normalization overwrites quantity with the parsed value.
Edit the string to `"{\"quantity\":8}"`, save, and watch the result retract.
Keep the surrounding JSON and its escaped string valid.

The `normalize` feature enables the optional `drasi-middleware` dependency
with its `parse_json` and `promote` Cargo features. The companion builds its
middleware registry from `drasi_middleware::source_middleware_factories()`, not
from `DrasiLib`. A normalization component has this construction:

<!-- excerpt: stockroom/src/main.rs#normalization -->
```rust
fn normalization() -> anyhow::Result<MiddlewareModel> {
    MiddlewareModel::new(
        MiddlewareModelDefinition {
            id: component_id(760),
            output_stream: StreamId::try_new("normalize/out")?,
            middleware: serde_json::from_value(serde_json::json!([
                {"kind":"parseJson","name":"read-payload","config":{
                    "targetProperty":"payload","outputProperty":"parsed","onError":"fail",
                    "maxJsonBytes":65536,"maxNestingDepth":8
                }},
                {"kind":"promote","name":"quantity-at-root","config":{
                    "mappings":[{"path":"$.parsed.quantity","targetName":"quantity"}],
                    "onConflict":"overwrite","onError":"fail"
                }}
            ]))?,
            pipeline: vec!["read-payload".into(), "quantity-at-root".into()],
        },
        middleware_registry(),
    )
}

#[cfg(feature = "normalize")]
fn middleware_registry() -> Arc<drasi_core::middleware::MiddlewareTypeRegistry> {
    let mut registry = drasi_core::middleware::MiddlewareTypeRegistry::new();
    for factory in drasi_middleware::source_middleware_factories() {
        registry.register(factory);
    }
    Arc::new(registry)
}
```

Add it as a continuous model, bind `normalize/out`, and connect
`inventory/out -> normalize/in -> low-stock/in`. Keep `sku` and `minimum`
in the input, or map them as well. A normalization pipeline cannot manufacture
business fields it was never supplied.

`middleware` declares named instances; `pipeline` selects them in execution
order. Declaring a middleware instance does not automatically run it.
Unknown kinds, duplicate names, and missing pipeline entries are errors.
The registry contains the implementations enabled in the build.

The same normalization can run inside a query: the query's `middleware`
setting declares the instances, and each entry of its `inputs` setting names
the pipeline applied to that input. The query plugin builds its registry from
the same middleware implementations. For example, an input entry is:

<!-- illustration: source-pipeline -->
```rust
drasi_lib::config::QueryInputConfig {
    component: drasi_lib::config::ComponentReference::Name(ComponentName::try_new("inventory")?),
    enable_bootstrap: None,
    port: None,
    nodes: vec!["Product".into()],
    relations: vec![],
    pipeline: vec!["read-payload".into(), "quantity-at-root".into()],
}
```

Use a separate continuous model when several downstream subscribers need the same
normalized stream. Use query-local middleware when normalization belongs to
that query's processing state. In either case, data connections still
determine which input reaches the query.

The input selector names the **immediate connected producer**, not the namespace
inside its records. The example above applies when `inventory/out` connects
directly to the query. After `inventory -> audit -> query`, select `audit` (and
its output port when needed), even though the records still name `inventory`.
The graph takes the producer from the connection, never from the records.
The `nodes` and `relations` lists describe input subscription interests; they are
not a general-purpose filter installed on every pipe. Apply the query's
`MATCH`/`WHERE` predicates or a deliberately chosen continuous model for data selection,
and do not confuse declaration metadata with maintained filtering semantics.

#### Choose transformations by their data contract

| Middleware | Use in Stockroom | Important constraint |
|---|---|---|
| `decoder` | Decode base64, base64url, hex, URL, or JSON-escaped properties | Decoding text is not parsing it; order the parsing step afterward |
| `parseJson` | Interpret a string property as structured data | Bound input size and nesting; choose fail/skip behavior explicitly |
| `promote` | Copy nested values to named properties | Decide whether conflicting destination values overwrite, skip, or fail |
| `relabel` | Map upstream labels to the application's graph vocabulary | Labels on deletions must be normalized too |
| `map` | Select and reshape changes using JSONPath | A stateless event mapper (see below); preserve IDs and account for the fields available in delete images |
| `jq` | Express more elaborate selection and reshaping | A stateless event mapper; jq expressions have their own quoting and error behavior |
| `unwind` | Expand warehouse bins into maintained child nodes and relationships | Stable child keys and previous-element state are essential |

Each kind has a corresponding `drasi-middleware` Cargo feature (`parseJson`
is `parse_json`).
`jq` uses system libjq; `bundled-jq` builds it.
Enable just the transformations the application uses.

`map` and `jq` are **event mappers**. Each rule looks only at the data in the
incoming event, keeps no memory of earlier input or output, and ignores an event
that makes no sense for it. A `Replace` maps to a `Replace` by default, and
`"op": "Replace"` can be configured. An update that carries property removals
cannot in general be mapped without knowing what came before, so that `update`
rule is skipped (a debug diagnostic is logged) rather than failing; explicit
rules that produce `Insert`, `Replace` or `Delete` can still run. A missing
selection or unmatched rule produces no mapped event, while a malformed change or
a failing configured expression is still an error. Scheduling controls, such
as a query's `Future` notification, pass through unmapped. Use an event mapper for
reshaping each event. If you need a *maintained* derived dataset (retracting
outputs that stop matching a filter, or re-keying outputs), that is a different,
stateful component: the
[Continuous View](../../../components/continuous-models/view/README.md).
Its `drasi.continuous-model/view` factory reconstructs complete images, applies a
pipeline of declared stateless middleware (decoder, map, parseJson, promote,
relabel) and remembers the exact outputs to retract. Configure
map insert rules that produce complete projected images, rather than event
update/delete rules. It runs on the same stateful continuous model runtime as the
query, so it can bootstrap from its input and, with a persistent processing
state store, keeps its view across restarts.

Unwind illustrates why apparently simple transformation can be stateful.
When a bin disappears from a warehouse's array, the old child must be deleted.
The continuous model needs the previous parent and children to compute that change.
An omitted selected array is an empty selection, not "leave old children
unchanged." Later steps must preserve the identities and fields needed for the
next update.

`MiddlewareModel::new` keeps its state in memory. Its `new_durable`
constructor uses `DurableMiddlewareOptions` and an atomic persistent state store
to save prior elements, input progress, and output together. Durable outgoing
connections are required. A recoverable pipeline needs durable processing
state in the continuous model as well as retained input and output.

The [middleware guide](../../../docs/reference/middleware-model.md) and
[middleware configurations](../../../middleware/README.md) provide larger
mapping examples and exact options.

Some calculations are packaged as continuous model plugins instead. Each
reads and writes standard graph changes, so any source or query can feed it,
and each is configured like the HTTP and SSE plugins earlier in this chapter:

A factory's **kind** is written `<publisher>.<role>/<name>`. For example,
`drasi.continuous-model/arithmetic` names Drasi's arithmetic continuous model.
The role is the job it performs in the graph; the kind selects its implementation.
Stockroom's own plugins use `stockroom` as their publisher in Part V.

| Continuous model | Factory | Maintains |
|---|---|---|
| [Arithmetic](../../../components/continuous-models/arithmetic/README.md) | `drasi.continuous-model/arithmetic` | A calculated value, `(value + add) * multiply`, for each input record |
| [Policy](../../../components/continuous-models/policy/README.md) | `drasi.continuous-model/policy` | One decision record per input element, evaluated by your Rego policy |
| [Optimization](../../../components/continuous-models/optimizer/README.md) | `drasi.continuous-model/optimization` | Solution, status and scenario rows of a linear or mixed-integer model, re-solved when its input data changes |
| [Geometry](../../../components/continuous-models/geometry/README.md) | `drasi.continuous-model/geometry` | One relation record for each pair of shapes that satisfies a configured spatial relation |
| [View](../../../components/continuous-models/view/README.md) | `drasi.continuous-model/view` | A retractable projection of its input, described above |

Use a query when the calculation is a pattern over graph data, and one of
these when it is a decision, a model or a geometric relation over the current
records.

#### Bound expansion and scheduled work

A continuous model can emit no outputs to filter an input, or several to expand it.
Returning a huge vector keeps all those outputs in memory and can monopolize
processing. For incremental output, keep a bounded pending queue:

<!-- illustration: continuation-chunk -->
```rust
fn next_chunk(
    pending: &mut std::collections::VecDeque<OutputEnvelope>,
) -> Vec<OutputEnvelope> {
    let count = pending.len().min(64);
    pending.drain(..count).collect()
}
```

Return the first chunk from `transform`, report remaining work with
`has_pending_emissions`, and produce later chunks from `continue_transform`.
The graph completes the continuations before accepting another input or
acknowledging the original. Bound total retained expansion as well as the size
of each chunk.

For time-driven work, expose a `WakeupSource` and implement `on_wakeup`.
`wait` must suspend, not spin, until work may be ready; `has_pending` lets a
finite graph account for outstanding scheduled work. Persist both schedules
and their completion when timers must recover. A wall-clock alarm held only in
a Rust field is volatile.

A wakeup whose schedule must survive a restart needs persistent state, which
Part III introduces; [Chapter 22](#choose-the-stateful-runtime-and-indexed-processing)
shows the scheduling service a continuous model plugin uses for it.

A `Service` can run a periodic health activity without data ports.
Its `run` future must yield, and its pause/stop hooks must account for any
workers it owns. Use a data source when the activity produces records that
belong in the pipeline instead.

**Summary.** Composition separates ingestion, normalization, calculation, and
consumption without adding another execution engine. Schemas and descriptions
keep boundaries explicit, and the graph checks every connection against them
before data flows. Reactions classify delivery failures, so an outage is retried
and a rejected change stops the pipeline deliberately. Continuations and
wakeups let components do bounded work. Next, choose how connected components
share capacity and ordering.

### 6. Control flow, ordering, and memory

Stockroom works while every component is fast. Now consider a burst of
inventory updates, a quiet catalog, or an alert reaction that slows down.
Queue and ordering choices determine what the application does under those
conditions. At the end of this chapter you will be able to size Stockroom's
pipes, choose a transport and ordering policy, and merge two sources by time.

#### Size one concrete path

Use the `totals` lesson and add several products in one saved file. Each changed
product creates input work; a saved file is not necessarily one atomic source
transaction. In `build_application`, change the bounded pipe capacity from 8
to 1 and rerun. The answer is unchanged, but the source and query must wait
more frequently for the next component.

Choose capacity from the burst you need to absorb and the slowest required
subscriber's service rate. If input averages 500 envelopes/second and a subscriber
can pause for two seconds, at least 1,000 envelopes can accumulate before
considering existing backlog. Multiply by representative **complete envelope**
size and include component/backend overhead before deciding whether that
buffer fits. A sustained producer rate above subscriber capacity needs more
processing capacity or a different policy, not an ever-growing queue.

**Try it.** Run `totals` with pipe capacity 1 and then 8. Save the same group of
product edits in each run. Verify that the final answer agrees, and identify
which buffers absorb the burst rather than treating larger capacity as faster
query evaluation.

#### Follow backpressure upstream

The first program uses bounded FIFO pipes. When `alerts` cannot finish writing
its output, its graph input fills, the query's forwarding waits, and pressure
eventually reaches `inventory`. This is useful: the producer cannot create an
unlimited hidden backlog in the graph pipes.

A buffer absorbs a temporary imbalance. Sustained throughput remains limited
by the slowest required stage. Count all buffering locations:
application channels, graph pipes, a continuous model's pending output, retained
journals, and any destination client queues.

Keep three different purposes separate:

| Buffer | Holds | Freed by |
|---|---|---|
| Volatile input/dispatch queue | Work waiting to be received | The receiver taking work |
| Query outbox | Retained logical query emissions | Its retention and output-confirmation rules |
| Acknowledged journal | Work owed to required subscribers | The required progress/retirement rules |

A queue slot becoming available is not evidence that business work completed.

#### Select a transport policy

Use `BoundedPipeConfig` for ordinary lossless-in-memory FIFO and backpressure.
Use `BroadcastPipeConfig` only when its lag policy fits the subscriber:
Report fails visibly on lag; SkipWithNotification explicitly reports skipped
data and continues. A disposable dashboard can accept a rebuild after lag;
a replenishment order processor usually cannot.

`RetainedPipe` retains unacknowledged work through a supplied store.
`QosChannel` shares one journal among named subscribers with separate cursors.
Their persistence and recovery choices are developed in Chapter 12.
Retention under Backpressure preserves outstanding obligations; PruneOldest
deliberately trades them away.

Port `PipeRequirements` and graph-level `requirements` assert required
capabilities. Supply services that implement them: a memory pipe
rejects a durable-acceptance requirement.

Fan-out shares immutable payloads but forwards in edge declaration order.
A slow required branch can backpressure its siblings through the producer.
Branches therefore share producer pressure. Partial fan-out is possible if an
earlier branch accepts before a later one fails.

#### Bound bytes as well as messages

For variable-sized input, replace a bounded edge's configuration with:

<!-- illustration: byte-pipe -->
```rust
ByteBoundedPipeConfig {
    capacity: 8,
    max_bytes: 1024 * 1024,
}
```

Both limits must be positive. The charge covers the complete binary envelope,
including identifiers, metadata, annotations, and lineage, not only the JSON
payload. Each independent fan-out pipe charges its own envelope.

An oversized envelope may occupy an otherwise empty byte-bounded pipe by itself.
The budget is therefore **not a maximum message size or a process-memory cap**.
Use bounded codecs and input validation for a hard message-size limit.
The budget excludes component state, work already received, serialization
scratch space, and backend caches.

Ranked and broadcast pipes remain count-bounded. The
[persistent journal limits](#bound-retained-history-and-caches) in Chapter 12 add
storage admission and decoded-cache limits once the retained owner is introduced.

#### Decide what "ordered" means

FIFO orders a producer's emissions by sequence. With several inputs, the
default `InputMergePolicy::Arrival` processes available work without imposing
a global source-time order.

`InputMergePolicy::EventTimeAcrossStreams` compares available stream heads.
It preserves each stream's order and does not wait for unseen input from a
quiet producer. `RankedInputPipeConfig` additionally uses a shared
ranked queue and declared source ranks; it is not a switch that makes unrelated
queues one globally ordered stream.

Each event also states how a receiving query treats stale changes
(`SystemMetadata::ordering`). Source data uses `ChangeOrdering::EventTime`: a
change older than the element's accepted time is skipped. A query's own output is
published with `ChangeOrdering::ProducerSequence`, so a downstream query follows
the producing query's validated output order and still applies a correction that
carries an older business time. Scheduled work is carried by a separate
event-local control, not by the data records. These are set by the producing
component; an application normally only chooses to connect or not.

Neither policy can move a late event before work already evaluated. If a
warehouse total must use a bounded source-time reorder window, make that
processing stage explicit.

#### Merge by source-change time

Place `SourceTimeMergeModel` before the query:

```mermaid
flowchart LR
    Inventory --> Merge["source-time merge"]
    Catalog --> Merge
    Merge --> Query["warehouse query"]
    Merge -. optional late output .-> Late["late-event handler"]
```

For example:

<!-- illustration: time-merge -->
```rust
let merger = SourceTimeMergeModel::new(
    SourceTimeMergeDefinition {
        graph_id: GRAPH.into(),
        id: component_id(771),
        sources: vec![
            StreamId::try_new("inventory/out")?,
            StreamId::try_new("catalog/out")?,
        ],
        output_stream: StreamId::try_new("merge/out")?,
        late_output_stream: None,
        reorder_window_ms: 2_000,
        max_wait_ms: 5_000,
        idle_timeout_ms: Some(10_000),
        max_buffered_events: NonZeroUsize::new(256).expect("positive capacity"),
        max_buffered_bytes: NonZeroUsize::new(1024 * 1024).expect("positive capacity"),
        late_policy: LateEventPolicy::FailAndRetain,
    },
    GraphChangeCodec::schema(),
)?;
let observations = merger.subscribe();
```

`GRAPH` is `ComponentBatch::GRAPH_ID`, the identity of the graph inside
`DrasiLib`; the companion defines it at the top of `main.rs` for the
persistent lessons.
Connect both sources to `merge/in`, bind `merge/out`, and connect it to the
query. Every input needs `SystemMetadata::timestamp()` containing its
source-change time. In the first source, that means replacing the codec's
`None` timestamp argument with the source-supplied value. Element
`effective_from` is not an automatic substitute.

The merger can reorder timestamps within a source while requiring that
source's logical input sequences arrive in order. Ties use declared source
order and logical sequence among buffered events. A complete envelope remains
indivisible.

For early release, take the earliest buffered event by source time, declared
source rank, then logical sequence. Every **active** source must have an observed
maximum timestamp, and the candidate must be at or before **each maximum minus
`reorder_window_ms`**. An unseen source blocks early release until its idle grace
expires; there must still be at least one active source. A new event only raises,
never lowers, its source's observed maximum.

Separately, **any** expired residence deadline makes the earliest buffered event
eligible. This drains earlier source times first, even if the event whose deadline
expired is not first in timestamp order. Idle timeout is measured from source
activity, with a grace period at activation. Idleness is not proof that an earlier
event cannot arrive.

For the settings above, the following trace uses milliseconds, initially empty
buffers and uncongested output. Each source's logical sequences increase in arrival
order even where its timestamps do not:

| Residence clock | Arrival or timer | Decision |
|---|---|---|
| 0 | inventory time 10,000 | Hold: catalog has not yet been observed |
| 100 | inventory time 14,000 | Inventory cutoff is 12,000; catalog still blocks |
| 200 | catalog time 12,000 | Cutoffs are 12,000 and 10,000; emit inventory 10,000 |
| 300 | inventory time 13,000 | Its maximum remains 14,000; catalog cutoff still holds the remaining events |
| 400 | catalog time 16,000 | Cutoffs are 12,000 and 14,000; emit catalog 12,000, hold inventory 13,000 and 14,000 |
| 5,100 | The time-14,000 event reaches its 5,000-ms residence deadline | Emit time 13,000 first, then 14,000; the expired deadline makes the earlier event eligible too |
| 5,400 | Catalog time 16,000 reaches its deadline | Emit 16,000 even though the inventory cutoff has not advanced |
| 10,000 / 10,100 | Inventory times 20,000 then 22,000 | Hold 20,000 while catalog remains active |
| 10,400 | Catalog becomes idle, 10,000 ms after its last activity | Inventory's cutoff is 20,000; emit 20,000 without waiting for its residence deadline |

Equal timestamps use the declared source order and then logical sequence.
An event with time 19,999 arriving after the final emission is late, while equal
time is not late. If all sources become idle, only residence expiry can release
otherwise held work. Backpressure can delay every delivery in this trace:
`max_wait_ms` bounds eligibility, not completion at the subscriber.

An input older than the emitted time frontier is late. FailAndRetain holds it
and reports a typed error; Route sends it to an explicitly connected `late`
output; Discard explicitly drops it and reports that choice. Routing late data
does not automatically correct answers already published by the query.

The count and byte limits include held and unconfirmed work. Unlike the
byte-bounded FIFO, this merger rejects an individually oversized input.
Capacity errors leave retry and input retention with the upstream owner.

`new_durable` adds atomic persistence of the buffer, progress, held input,
and unconfirmed output, with lossless durable output requirements.
Reconstruction validates the configuration and restarts residence waits;
downtime does not invent source progress. Its persistence cost grows with
the bounded saved window. The
[source-time merge guide](../../../docs/reference/time-merge.md)
details release rules and recovery.

#### Understand concurrency

Top-level nodes run in independently scheduled, graph-owned Tokio tasks.
Mutable work on one component remains serialized. On a multi-threaded executor,
independent nodes can use different workers; on a current-thread executor,
they interleave but cannot perform CPU work on several cores at once.

Shared storage gates, graph shape, and slow subscribers still constrain parallelism.
The runtime bounds continuously ready work per node, but it cannot preempt
an infinite synchronous loop inside custom code. Use asynchronous I/O and
bounded computation; merely placing a blocking call inside `async fn` does
not make it nonblocking.

**Summary.** Capacity controls burst absorption, ordering controls which
available change is next, and retention controls what can be recovered.
They are different decisions. Bounded work and explicit backpressure keep
Stockroom understandable when input or subscribers stop behaving ideally.

### 7. Own the runtime lifecycle

An embedded runtime is part of the application's lifetime. Stockroom needs to
know when it is usable, stop without abandoning ownership, and distinguish an
idle source from a damaged component. At the end of this chapter you will know
what each lifecycle call does to Stockroom's components and how to start and
stop them without losing ownership.

#### Follow an object from creation to disposal

A component definition is a recipe; a constructed Rust object is one instance
of that recipe. Drasi accepts the definition and assigns its ID before any
factory runs. It then constructs the object, reads its description, binds the
resources the object declared, checks each connected edge against the
descriptions at both ends ([Chapter 5](#declare-what-a-component-guarantees)),
and drives it through six **lifecycle hooks**: async methods of
`Component` that the graph awaits. Rust's `Drop` cannot await, so
cleanup that performs I/O belongs in these hooks.

```mermaid
stateDiagram-v2
    [*] --> Constructed: create
    Constructed --> Initialized: initialize
    Constructed --> Disposed: dispose after a failed initialize
    Initialized --> Running: start
    Running --> Paused: pause
    Paused --> Running: resume
    Running --> Stopped: stop
    Paused --> Stopped: stop
    Stopped --> Running: start
    Initialized --> Disposed: dispose
    Stopped --> Disposed: dispose
    Disposed --> [*]
```

| Hook | When the graph calls it | Put this work here |
|---|---|---|
| `initialize(&InitializeContext)` | Once per object, after its resources are bound and before its first start | Open resources that last as long as the object; load and check initial data |
| `start(&StartContext)` | Each time the component is activated | Start the workers and connections used while processing |
| `pause(&PauseContext)` | When the graph holds processing at a safe point, for example to apply an update | Hold your own workers without closing anything |
| `resume(&ResumeContext)` | After a completed pause | Let held workers continue |
| `stop(&StopContext)` | Each time an activation ends, including after a failed start | Stop and join workers; keep what a later `start` needs |
| `dispose(&DisposeContext)` | Once, when the object is retired | Release everything the object holds; erase its saved data when the component is removed |

The graph calls processing methods such as `next`, `transform` and `handle`
only while the component is running: after `start` succeeds and before the next
`pause` or `stop`. Hooks and processing methods take `&mut self`, so they never
run concurrently on one object. A normal stop and start reuse the same
initialized object: `initialize` does not run again, and the component keeps its
ID. Keeping the object does not by itself keep all of its data; each component
documents which state survives a stop and start. `DrasiLib::shutdown` stops and
disposes every object, and the instance cannot be started again. It does not
delete stored data.

Failures follow the same shape:

- If `initialize` fails, the object never starts. The graph disposes it with
  `DisposeReason::InitializationFailure`, records the failure, and never
  initializes that object again. Trying again needs a new object: reconcile a
  factory-created component after fixing the cause, and correct its definition
  first if the failure was terminal. An object you supplied directly stays
  failed.
- If `start` fails or is cancelled, the object is left partly started, and the
  component cannot start again until it has been stopped. The graph runs `stop`
  when you stop the component or shut the instance down, so write `stop` to
  clean up after a partial start as well as a full one.
- If `stop` or `dispose` fails, the graph keeps the object and its unfinished
  cleanup, and does not start the component again until cleanup succeeds.
  A retried `dispose` receives the same reason and intent.

**Pausing** is temporary: the activation, its connections and its workers stay
in place. The graph itself stops calling processing methods, so a component
whose work happens only inside those calls has nothing to do in `pause` and
`resume`. A component that runs its own task must hold that task in `pause`.
If it cannot, it returns `Err(LifecycleError::unsupported("reason").into())`;
the graph then reports that the pause failed instead of assuming that the work
stopped.

A component that runs its own workers, such as a listener task, should also
report their failures. `worker_failures` returns a `WorkerFailures` handle whose
async `wait` method completes with the error when a worker of the current
activation fails. While the component is processing, the graph waits on it
next to the processing loop, so a dead worker fails the component promptly as
a retryable processing failure, even when no processing call is running. The
graph drops the wait at every operation boundary, so `wait` must be
cancellation-safe and still report a failure that happened while nobody was
waiting. Stockroom's components need none, because all their work happens in
calls the graph makes.

Each hook receives a context describing the call:

| Context method | Meaning |
|---|---|
| `cancellation()` | A `CancellationToken` that the graph cancels when it stops waiting for the current operation |
| `deadline()` | When the graph stops waiting; reaching it does not undo work already done |
| `StopContext::mode()` | `StopMode::Drain` for ordinary stops, shutdown and updates: finish in-flight work, then join workers. `StopMode::Abort` when the object has been quarantined, for example after it panicked: cancel promptly, then join |
| `DisposeContext::reason()` | `Shutdown`, `Removal`, `Replacement` or `InitializationFailure` |
| `DisposeContext::intent()` | `StateIntent::Erase` when the component is removed or an update resets its state, otherwise `StateIntent::Preserve` |

A slow hook should watch its token, for example in `tokio::select!`, and
return when it is cancelled. The token belongs to the graph operation that
called the hook, not to the component's activation: a worker started in `start`
needs its own token, which `stop` cancels before joining the worker. Keep the
worker's `JoinHandle` until the join completes, so that a cancelled `stop` can
be retried.

A component's state lives as long as the component: deleting it, by any path,
produces `StateIntent::Erase`, and a component that saved nothing completes it
as a no-op. An update that resets a component's state erases it too
([Chapter 18](#change-a-components-configuration)):

| Request | `dispose` receives |
|---|---|
| Omit the component from a desired definition | `Removal` with `Erase` |
| `remove_source_by_name(name)`, `remove_reaction_by_name(name)` or `remove_continuous_model_by_name(name)` | `Removal` with `Erase` |
| `remove_component(id, ComponentRemoval { .. })` | `Removal` with `Erase` |
| A `Recreate` update with `Reset` data, for a factory that cannot rebuild state itself | `Replacement` with `Erase` |
| Any other `Recreate` update replaces the object | `Replacement` with `Preserve` |
| `DrasiLib::shutdown` or a failed `initialize` | `Shutdown` or `InitializationFailure`, always with `Preserve` |

`DrasiLib::remove_component` removes a source, query or reaction by ID and
waits until it has stopped and everything it holds is erased. It refuses
to remove a component that other components depend on. Set
`expected_revision` to reject the removal if the configuration has changed, and
reuse the same `request_id` to retry safely: a repeated request returns the
original receipt.

An erasing `dispose` deletes only state that this component saved itself, and
must be safe to repeat because a failed attempt is retried.

Hooks return `anyhow::Result<()>`. A plain error is reported as a terminal
failure of that operation; common transient I/O errors, such as a refused
connection, are reported as retryable. Return
`Err(LifecycleError::retryable(error).into())` when you know that retrying
could succeed.

Errors from processing methods follow the same classification, with one
exception. An error from a source's `next` or a continuous model's `transform` fails
the component. An error from a reaction's `handle` is a delivery failure instead:
the graph retries the input or applies the reaction's permanent-failure policy
([Chapter 5](#handle-delivery-failures)).

Stockroom's file source shows the common case. Its work happens in
`initialize` and in the graph-driven `next` method:

<!-- excerpt: stockroom/src/main.rs#file-lifecycle -->
```rust
async fn initialize(&mut self, _context: &InitializeContext) -> anyhow::Result<()> {
    self.reload().await
}

// The graph drives `next`; this source owns no worker to start, pause or stop.
async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
    Ok(())
}

async fn pause(&mut self, _context: &PauseContext) -> anyhow::Result<()> {
    Ok(())
}

async fn resume(&mut self, _context: &ResumeContext) -> anyhow::Result<()> {
    Ok(())
}

async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
    Ok(())
}

// The source saves nothing, so there is nothing to release or erase.
async fn dispose(&mut self, _context: &DisposeContext) -> anyhow::Result<()> {
    Ok(())
}
```

`initialize` validates and loads the file once for the object. The other hooks
have nothing to do: the graph drives polling, and the pending changes and
comparison state remain in the object between runs. The source saves no data,
so `dispose` succeeds for both intents.

A component with no lifecycle work at all, such as Chapter 5's `Audit`
continuous model, can write all six hooks with `passive_component_lifecycle!()`.
The macro's hooks all succeed, its `dispose` with either intent: such a
component saved nothing, so erasing it is a no-op. Its `pause`
also succeeds immediately, so use it only for a component that runs no work of
its own. Chapter 13 shows the hooks of a component with saved state.

**Try it.** Run
`cargo test --locked component_identity_and_lifecycle -- --nocapture`.
The test creates a component through the library's ID allocator, starts it,
renames it, stops and starts it through its handle, then shuts the instance
down. Its probe records each hook, with the stop mode and the dispose reason
and intent:

```text
Lifecycle: ["initialize", "start", "stop(Drain)", "start", "stop(Drain)", "dispose(Shutdown, Preserve)"]
```

One UUID identifies the logical component. A **generation** identifies a
particular constructed object with that UUID. Replacement creates a new
generation; renaming and a normal stop and start do not.

#### Exercise startup and shutdown

Run the file lesson, save an invalid JSON fragment, and observe the warning.
Restore valid JSON and observe recovery without restarting. Then use Ctrl-C
and restart Stockroom. The file provides a new initial snapshot; the in-memory
query is rebuilt.

Now temporarily give two products the same SKU and start the application.
Initialization fails with `duplicate record key` instead of reporting readiness.
This distinguishes an invalid initial definition/data set from a recoverable
bad save while a previously valid source is running.

The graph's **revision** identifies an accepted topology version. A separate
configuration revision identifies the saved definition. Neither is a query
row count. Part IV uses these values to reject changes based on outdated state.

#### Separate acceptance, construction, and readiness

A successful addition accepts a component definition. It does not prove that
a database connection opened or that processing is ready.
`ComponentHandle::wait_created` waits for the created generation to be published;
`wait_started` observes successful activation. These methods observe progress;
they do not request a start. Bound waits with an application deadline and use
current observations or the failure monitor for continuing health checks.

A valid declaration can be accepted before all of its dependencies are usable.
Inspect the component's observed state and the running topology when readiness
does not arrive: check source and resource availability as well as port
connections. Then supply what is missing, such as the `low-stock` query a
reaction waits for, and leave the rest alone: a waiting component starts by
itself once its dependency is usable, unless you set it not to start
automatically or stopped it explicitly, and supplying the dependency does not
change either choice. Retry only failures classified as retryable, rather
than treating every unready component as a failed constructor.

An empty graph and an unconnected declaration are valid starting points.
A connected output without its required stream binding is not: that connection
is rejected before processing starts. A successful `DrasiLib::start()` does not
mean every declared component is running; wait on the particular component you
need. The instance host remains available for management while dependencies are
missing after library startup returns.

**Try it.** In your copied `main.rs`, find the default edge list in
`build_application` and temporarily remove `(inventory_id, query_component_id.clone())`,
leaving `(query_component_id.clone(), alerts_component_id)`. Run `cargo run --locked`. The graph declaration and
instance start are accepted, and every component starts: an unconnected output
is a valid declaration, not a wait. Stockroom reports `Ready. Watching inventory.json`,
but saving a low quantity prints no alert, because no query reads inventory.
Readiness did not prove that data flows. Restore the edge (or add the
relationship later with `apply_desired_state`), rerun, and confirm that the
alert returns. A relationship whose peer component is not declared yet is a
named wait: its endpoint waits for `connection for '<component>:<port>'`.

A failed definition remains inspectable. Retryable acquisition failures can be
retried after their cause is repaired; unchanged terminal validation failures
need a corrected definition. An instance can contain a running query, a failed
reaction, and an unbound edge at the same time. Inspect per-component outcomes,
not just whether a graph handle exists.

Observed state separates realization, lifecycle, health, binding, and
availability. Running is not the same as healthy; a healthy source can be idle;
an exhausted finite source is not an unavailable listening source.

#### Read a readiness observation

Follow the missing-edge exercise through its distinct boundaries:

| Observation / wait | What is established | What is not established |
|---|---|---|
| `wait_created` | The requested generation is present as Created in a coherent registry publication | A connection, running worker or loaded query |
| `wait_started` | That generation completed activation | Continuing health, queue drain, or business completion |
| `QueryReader::wait_ready` (Stockroom's helper over the query's `wait_started`) | The query completed recovery or bootstrap and started | All pending input, output handoffs or subscriber work completed |
| Business-state predicate with a deadline | The particular answer/state the application awaited | Completion of unrelated inputs, other branches or timers |

In the exercise, the inventory object is realized and started while its output
has no connection. Inspect the running topology and each component's **binding**
instead of diagnosing an unhealthy file parser. After repair it may be started
and available but idle because there is no edit to emit. During startup, inspect:

| Dimension | Question to ask in the observed component snapshot |
|---|---|
| Realization | Was this definition constructed, or is construction deferred/failed? |
| Lifecycle | Is this constructed object stopped, activating, running or stopping? |
| Health | Is it healthy, degraded or unavailable, and what failure is recorded? |
| Binding | Are required resources, streams and connections present, and did each edge pass its description check? |
| Availability | Can this component currently offer its service? |

Two cases show why these are separate. A reaction retrying a delivery is Running
with Degraded health and a retryable failure; it has not failed. An edge that
fails its description check has binding state Failed, and its subscriber fails
with a terminal error that names the guarantee its input needs.

Use `inspect_inventory` / `inspect_graph` and the named
component's dependency waits to answer those questions; Chapter 8 covers retained
observation history. Query readiness can coexist with pending input, so continue
using the result predicate rather than assuming the ready flag means “caught up.”

#### Use readiness and control relationships

A component needing explicit readiness opts into
`requires_readiness_confirmation`. Its `bind_control` hook receives a
generation-bound `ComponentControl`; it calls `ready` only after the required
initialization is complete.

`require_downstream_ready` can hold upstream activation until required
subscribers confirm readiness. In a graph definition, the same choice is the
component's `waitForSubscribers: true`: before it starts, the component waits
until every component it connects to is ready. Await that explicit boundary
before sending input.

Control notifications communicate with authorized immediate neighbors through
`notify_downstream`, `notify_upstream`, or `notify_neighbor`. Ready/NotReady
describe readiness; Available/Unavailable describe availability.
A `ControlHandler` receives peer notifications independently of ordinary
mutable data operations.

Custom notifications can carry small configuration-independent signals, such
as "catalog refreshed." They are bounded control messages, not a bulk-data
transport or durable work queue. Replacement invalidates old generations and
connections. A handler may be cancelled when its connection becomes invalid;
that cannot undo an external action already performed.

#### Choose the right stop operation

| Operation | Purpose |
|---|---|
| Quiesce selected components | Park processing at supported safe boundaries while retaining ownership |
| `ComponentHandle::stop` or `DrasiLib::stop` | Stop processing and keep the initialized objects for a later start |
| `DrasiLib::shutdown` | Stop and dispose every object with `DisposeReason::Shutdown`, preserving saved state; this instance cannot restart |
| Standalone graph `dispose` | Release graph-owned resources after its run/cleanup boundary |
| Remove a component from the desired definition, or `remove_source_by_name(name)`, `remove_continuous_model_by_name(name)`, `remove_reaction_by_name(name)` or `remove_component` | Stop the component, then dispose it with `StateIntent::Erase` so that everything it holds is deleted |

An explicit stop is respected rather than waited out. A component whose
producer was explicitly stopped waits for it: its start reports it as blocked,
and it starts when the producer starts. Bound those starts with a readiness
deadline.

Quiescence is not a universal drain. Work from selected producers drains to
the supported boundary, while other queued input can remain owned.
It does not prove every retained message or external effect completed.

Graceful stop accounts for admitted operations, continuations, and required
forwarding before stop hooks. A timeout reports unfinished work. It does not
mean that a write rolled back or that the application may open another owner
of the same resource.

A producer may still need its progress owner while draining.
The runtime keeps that owner and its read capabilities alive until producer cleanup
finishes. For example, stopping a source with its own HTTP endpoint, such as the
SQLite source of Chapter 10, closes new requests but drains the ones it already
accepted through its existing worker. Cancelling a stop waiter
does not abandon the accepted stop operation or authorize a replacement owner.
Unrelated cleanup remains independent; a failed producer is not permission to
retire the owners it still needs.

Saved state is deleted only by the explicit removal calls above and by an
update that resets the component; stopping, pausing, replacing an object to
keep its data, or shutting down never deletes it. A configuration
change that removes a component also has recovery obligations that need
separate consideration in Chapter 18.

#### Name resource owners before sharing them

A **resource** is a service a component uses, such as a state store, a
bootstrap provider or a retained journal. A `ResourceSpecification` declares its
ID, purpose and ownership. A `ResourceHandle` is the typed service itself.
Declaring `ResourcePurpose::StateStore` does not open a database.

The purpose describes what the service is to its user: `StateStore` is the
store itself, while `State` is state kept in that store. This differs from a
resource's role: `ResourceRole` identifies a state store, secret store or
identity provider declared in a definition. Stockroom's query uses a state
store resource and the graph builds processing-state services over it.

| Assembly step | Responsibility |
|---|---|
| Declare | Name the service and its purpose, lifetime and dependencies |
| Provide or construct | Supply the handle, or acquire it through a declared constructor |
| Resolve | Pass only declared handles of the required type/cardinality to the component that uses them |
| Clean up | Stop users before releasing their prerequisites; retain ownership after incomplete cleanup |

`ResourceOwnership::Graph` makes the resource's cleanup part of graph lifecycle.
Borrowed ownership leaves that lifetime with the outer application. A borrowed
user cannot keep a graph-owned prerequisite alive after its graph is disposed.

The persistent Stockroom will use these different relationships:

```text
data:       SQLite source -> query -> output journal -> alert reaction
progress:   SQLite source reads the QuerySourceProgress published by query
storage:    query uses query indexes; journal uses journal indexes;
            alert reaction uses its completion/business-state transaction owner
```

The data arrows are not resource-dependency declarations. Two index sets opened
from the same store/path are not automatically one transaction. Pass the same
progress owner to the source and query, rather than constructing two
same-named owners. A cloned handle to that owner is appropriate; matching names
alone are not evidence.

Dependent resources declare prerequisite edges separately. For example, a
shared-storage journal depends on its storage group: construct the group
first and release it only after all journals/users finish cleanup. Replacement
can therefore reconstruct transitive users. Chapter 16 adds factory requirements
and saved recipes to this ownership model.

#### Preserve errors across cleanup

Public `DrasiLib` operations return `DrasiError`; graph APIs expose `GraphError`;
component and resource-plugin contracts commonly use `anyhow::Result`.
Use `DrasiError::classification()` for a public category and `downcast_ref()`
for retained typed causes.

An operation and its cleanup can both fail. `OperationFailures` retains every
cause even though the standard error source chain follows only the primary
one. Lifecycle reports likewise contain per-member failures.
`OperationSummary::CompletedWithFailures` requires inspecting the unsuccessful
members. Preserve the typed aggregate so callers can inspect every retained cause.

Instance-wide `start` can fail after independent components have already started.
Inspect the typed `PartialStartError`, retain the instance, and await `stop` or
`shutdown` as appropriate. A failed start is not a rollback of every component.
The lifecycle budget includes time spent waiting for admission and prerequisites,
not just the component hook. Cancelling or timing out the caller does not prove
that an already accepted operation stopped; the runtime retains that work and
its cleanup responsibility.

`GraphCleanupError` can itself retain a failed construction or
registration owner. Keep it and await its `cleanup` operation. Rejected supplied
objects can be recovered through `RejectedAddition`; otherwise their cleanup
remains graph-owned.

Shutdown has two separate answers: whether it succeeded, and whether all of its
cleanup finished. `DrasiLib::shutdown_with_outcome` returns both in a
`ShutdownOutcome`. Its `completion` is `Complete` when every instance-owned
cleanup finished and `Incomplete` when some cleanup is still owned or could not
be confirmed; its `result` keeps the original typed failures. Check both
fields: cleanup can complete with an error. For example, shutting down while a
reaction is still retrying a delivery completes its cleanup but returns that reaction's
last delivery error, because the held input was never delivered. Use
`completion` to decide whether a replacement may reopen the same storage.

A protected component panic quarantines that generation. Successful cleanup
does not repair it; reconstruct a fresh instance. A task boundary does not
contain a process abort, unsafe native memory fault, or synchronous code that
never yields. Chapter 19 provides a process boundary for those concerns.

#### Own a standalone graph when appropriate

`Graph::builder` is useful for a finite pipeline or independently owned
processing. `start()` returns a caller-polled `GraphRun`; creating
the future alone does no work.

For cancellation, request `GraphControl::cancel` and continue awaiting the run.
Dropping an unfinished run leaves cleanup required; subsequently await
`shutdown` or `dispose`. Only naturally completed standalone runs can restart
with retained component ownership. This is different from a supported
`DrasiLib::stop`/`start` cycle.

Use a `ComponentBatch` when the pipeline belongs to an existing `DrasiLib`,
and obtain query handles from that owner.

**Summary.** A component's object moves through six awaited hooks, and every
failure has a defined next step. Readiness is an explicit boundary,
cancellation is a request, and cleanup is awaited work. Retain the owner after
unsuccessful operations instead of hiding it behind a timeout. These rules make
both recovery and live replacement possible.

<a id="observing-the-application"></a>

### 8. Observe and diagnose the application

When Stockroom stops producing the alerts you expect, first find where
processing stopped. Drasi reports the state of the running graph directly, so
start with its inspection APIs instead of keeping your own copy of that state.
This chapter then sets up logging, traces and metrics, and shows how to
measure progress. At the end of this chapter you will be able to find where
Stockroom stopped, read its logs, and export its traces and metrics.

#### Diagnose a real failure

Read each message together with the component and the operation that produced
it:

| Symptom or message | Where it failed | Next action |
|---|---|---|
| `invalid inventory JSON` / `duplicate record key` | File parsing | Correct the file. A startup error needs a restart; a later bad save keeps the last valid state |
| `normalize mode requires --features normalize` | Build configuration | Rerun with the lesson's feature enabled |
| `load trusted library ...` | Plugin loading | Build the named package and pass the directory that contains it |
| Address already in use during plugin startup | Resource acquisition | Release or reconfigure the conflicting listener; inspect the failed component rather than assuming the query failed |
| `wait for component '...' readiness` / `deadline has elapsed` | Incomplete startup | Read the missing connection or dependency named in the message; for query readiness, inspect bootstrap progress |
| `component 'webhook' is retrying: ...` | Outgoing delivery, transient failure | The component has not failed: the graph keeps the change and retries it. Restore the receiver; Stockroom prints `component 'webhook' recovered` after the next successful delivery |
| `component 'webhook' failed: ... permanent delivery failure ...` | Outgoing delivery, permanent failure | The destination rejected the change. Under its Stall policy the reaction stops at that change, and Stockroom exits; correct the destination or the data, then restart |
| `shutting down computation graph: ... failed during handle: transient delivery failure ...` | Stopped while a reaction was retrying | That change was never delivered. Restore the receiver before you stop Stockroom; Part III shows how to retain output until it is delivered |
| `create new key file ...: File exists` | Key generation | Keep the existing key or choose another output path |
| `query configuration changed; explicit reset/rebootstrap is required` | Persistent query identity | Keep the saved state and choose an explicit reset or rebuild |
| `live result stream closed or lagged; rebuild the view` | Volatile live stream | Rebuild the view from a fresh snapshot instead of continuing after the gap |
| `Saved reorders unavailable: enumeration index missing or stale` | Saved business-state format | Keep the per-record state; listing every saved reorder requires a matching view index |

[Handle delivery failures](#handle-delivery-failures) explains which delivery
failures the graph retries and which stop a reaction.

**Try it.** Run `cargo run --locked`, then delete the last `]` from
`inventory.json` and save. Stockroom keeps running, and the message names the
file and the parsing step, not the graph:

```text
inventory.json: invalid inventory JSON: EOF while parsing a list at line 8 column 0. Keeping the last valid state; retrying.
```

The query still holds the last valid inventory. Restore the `]`, lower the
quantity to 3 and save:

```text
inventory.json is valid again; watching for changes.
low-stock: [{"quantity":3,"sku":"bolts"}]
```

For lifecycle detail, run `RUST_LOG=info cargo run --locked`. An empty result is
not a failure: a product above its minimum produces no low-stock row. The tests
in [Chapter 4](#test-your-application) wait for the expected business state and
fail after a bounded time if it never arrives.

Stockroom prints each failure on its own line, prefixed with `Stockroom:`, as
the outermost context followed by the root cause. When an operation such as
shutdown wraps a group of failures, each line keeps that outer context. A
cleanup failure that follows an earlier failure is printed as well, and the
process exits with status 1.

#### Start with state, then inspect history

`DrasiLib` answers questions about the running graph directly:

| Question | Call |
|---|---|
| Is the graph running, and at which revision? | `graph_info` |
| What is each component's current lifecycle, health, failure, and dependency wait? | `inspect_graph`, then `GraphInspector::snapshot` |
| What changed, and in which order? | `GraphInspector::subscribe` for the latest state; `history` for up to the latest 256 publications |
| Which components, resources, and shared dependencies exist? | `inspect_inventory` |
| Which continuous models, queries included, exist, and what state are they in? | `list_continuous_models`, `get_continuous_model_status_by_name` |
| Which reactions exist, and which components does each subscribe to? | `list_reactions`, `get_reaction_info_by_name` (its `ReactionRuntime.inputs`) |

Each *publication* from the inspector is one consistent `GraphInspection`:
a sequence number, the desired graph (what has been declared), and the observed
state of every component.

Stockroom's monitor, `cli::Health`, subscribes to the inspector before startup,
so it also sees failures that happen while the graph starts. It checks every
component in each publication, including components added later, such as a
webhook:

<!-- excerpt: stockroom/src/cli.rs#health-inspect -->
```rust
fn inspect(&mut self, snapshot: &GraphInspection) -> anyhow::Result<()> {
    let mut failures = Vec::new();
    for (id, component) in &snapshot.observed.components {
        let label = snapshot
            .desired
            .component_by_id(id)
            .map_or_else(|| id.to_string(), |node| node.name.to_string());
        match &component.failure {
            // The graph keeps retrying this input; the component has not failed.
            Some(failure)
                if failure.phase == FailurePhase::Processing
                    && failure.disposition == FailureDisposition::Retryable
                    && component.lifecycle != ComponentLifecycle::Failed =>
            {
                if self.retrying.insert(id.clone()) {
                    let cause = delivery_cause(&failure.cause);
                    self.notice(format!("component '{label}' is retrying: {cause}"));
                }
            }
            Some(failure) => failures.push(
                anyhow::Error::new(GraphError::Reported {
                    cause: failure.cause.clone(),
                })
                .context(format!("component '{label}' failed")),
            ),
            None => {
                if self.retrying.remove(id) && component.health == ComponentHealth::Healthy {
                    self.notice(format!("component '{label}' recovered"));
                }
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(
            drasi_lib::error::OperationFailures::new("Stockroom component failure", failures)
                .into(),
        )
    }
}
```

A reaction that is retrying a delivery has not failed. Its lifecycle stays
`Running`, its health is `Degraded`, and its `failure` holds the last error as a
retryable `Processing` failure until a delivery succeeds
([Handle delivery failures](#handle-delivery-failures)). The monitor prints one
`is retrying` notice to stderr when retrying starts, and a `recovered` notice
when the failure has cleared and the component is `Healthy` again;
`delivery_cause` keeps the reaction's own error and drops the graph's wrappers. Any
other failure is returned as `component '<name>' failed: <cause>`, and Stockroom
shuts down and exits. Dependency waits, and alerts that the persistence lesson
holds on purpose, are not failures.

A watch channel keeps only the latest publication, so a failure followed
quickly by cleanup could be missed between two reads. `Health::check` therefore
reads every publication since the last one it saw, using `history`. If the
publications it needs are no longer retained, it stops with
`component observation history was lost; stop and inspect the graph` instead of
assuming that the application stayed healthy. The monitor supervises one
running process; it is not a durable audit log.

An observation describes one *generation* of a component: one constructed
object. Keep the generation and the graph revision with anything you record,
because after a replacement the same name refers to a different object. If your
application runs its own health probes, report each result with
`GraphControl::report_health`, passing the graph revision and a
`HealthObservation` with the probed component's `generation` and `operation`.
The graph rejects a report for an earlier revision, generation, or operation, so
a probe of a replaced object cannot change its successor's health.

Lifecycle events, from `DrasiLib::subscribe_all_component_events`, explain
transitions such as a component starting or stopping. If your receiver misses
events, read the current snapshot instead of reconstructing state from the
events you have.

Distinguish three kinds of snapshot:

| Snapshot | Answers |
|---|---|
| Observed graph state | What is constructed, running, bound, or failing at this moment? |
| Current contents a reaction receives | Which rows did the query hold when a reaction's snapshot input started? |
| Configuration snapshot | Which definitions and resource recipes describe the application? |

A reaction with a snapshot input receives a query's rows; the application never
reads them from the query directly. `ContinuousModelSnapshot` holds a
continuous model's settings and status. A configuration export is not a backup
of processing state.

`TopologySource` publishes the inspector's state as graph data, so a
continuous query can watch the application's own structure. Create it from a
`GraphInspector`, or declare it with its standard factory,
`drasi.source/topology`, whose `inspection` dependency DrasiLib supplies from the
graph's own inspector. It follows the latest state; use `history` when
you need every transition. It reads the same publications as the inspector,
never changes components, and omits configuration values, secrets, and failure
messages.

<a id="own-the-applications-logging"></a>
<a id="install-tracing-once"></a>

#### Set up logging

Drasi writes log messages with the [`tracing`](https://docs.rs/tracing) and
`log` crates. A process has one global tracing *subscriber*, which filters
messages and writes them out; `log` records reach it through a bridge. Drasi
also keeps a short history of each component's messages that your application
can read. A `ComponentLogRuntime` captures that history from inside the
subscriber. You choose who installs the subscriber.

**Use Drasi's default.** If you do nothing, the first `build()` in the process
installs a subscriber that writes to stdout, together with the `log` bridge.
Its filter comes from `RUST_LOG`, read once at installation, and defaults to
`info`. Every later instance built the same way shares it, and
`DrasiLib::shutdown` leaves it running. To also see messages written before the
first `build()`, such as those from component constructors, call
`drasi_lib::init_default_subscriber()` at the start of `main`. It returns the
shared runtime, which `DrasiLib::component_logging()` also returns; you need
not keep it. Shutting that runtime down is final for the process: afterwards
`init_default_subscriber()` returns `LoggingError::Closed`, and every later
`build()` that relies on the default fails.

**Install your own.** Stockroom writes its results to stdout, so it cannot use
the default: log messages would be mixed into its output. It installs its own
subscriber, which writes to stderr and shows only warnings and errors unless
`RUST_LOG` sets another filter. An application that owns the subscriber:

1. Creates one `ComponentLogRuntime` and adds its `layer()` to the subscriber,
   next to the layers that write output. Each layer gets its own filter; a
   filter on the whole subscriber also removes the spans that carry component
   labels and traces.
2. Installs the subscriber, and the `log` bridge, before it builds any
   `DrasiLib`; `try_init()` from `tracing-subscriber` installs both.
3. Passes the same runtime to every builder with `with_component_logging`.

Without step 3, `build()` refuses to replace the subscriber or `log` logger
that is already installed. It fails with `automatic component logging failed`,
caused by `LoggingError::LoggerConflict` or `LoggingError::SubscriberConflict`,
and every later `build()` without a runtime in the process fails the same way.
In the opposite order, a `DrasiLib` built first installs the default
subscriber, and the application's `init()` then panics; `try_init()` returns an
error instead. A runtime whose `layer()` is not part of the installed
subscriber does not fail the build, but it captures no history from `tracing`
or `log` messages.

Stockroom's setup uses `tracing-subscriber` with its `env-filter` feature:

<!-- excerpt: stockroom/src/main.rs#host-tracing -->
```rust
async fn init_tracing() -> anyhow::Result<drasi_lib::ComponentLogRuntime> {
    use drasi_lib::observability::{ComponentLogRuntime, LogPolicy};
    use tracing_subscriber::{prelude::*, EnvFilter};

    let filter = match std::env::var("RUST_LOG") {
        Ok(value) => EnvFilter::try_new(value)?,
        Err(std::env::VarError::NotPresent) => EnvFilter::new("warn"),
        Err(error) => return Err(error.into()),
    };
    let logging = ComponentLogRuntime::new(LogPolicy::new(&filter.to_string())?)?;
    let setup: anyhow::Result<()> = (|| {
        tracing_subscriber::registry()
            .with(logging.layer())
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_filter(filter),
            )
            .try_init()?;
        HOST_LOGGING
            .set(logging.clone())
            .map_err(|_| anyhow::anyhow!("host logging is already initialized"))?;
        Ok(())
    })();
    match setup {
        Ok(()) => Ok(logging),
        Err(error) => finish_logging(&logging, Err(error)).await,
    }
}
```

`run_cli` calls `init_tracing` once, before any component is constructed. The
`HOST_LOGGING` static keeps the runtime so that the `component_logging()` helper
can pass it to every builder: this is the
`.with_component_logging(component_logging()?)` call in
[Chapter 1](#build-components-and-give-them-names). When `init_tracing` has not
run, as in the starter's unit tests, `component_logging()` returns Drasi's
default runtime instead. `finish_logging` awaits `ComponentLogRuntime::shutdown`
with a two-second limit and reports a cleanup failure together with any earlier
error. `init_tracing` calls it when the subscriber cannot be installed, and
`run_cli` calls it after the application has shut down, whether or not the
application succeeded.

Logging is configured separately from traces and metrics. The default
`TelemetryProfile::Off` leaves logging on, and `RUST_LOG=off` does not stop a
trace export that has its own filter. Setting up logging never installs a
metrics recorder or exporter.

Drasi labels a message with its component when the message is written while
that component is working: in one of its hooks, during processing, or in code
those call. A task you spawn does not inherit that context. Start a
component's long-lived task with
`drasi_lib::workers::spawn_owned_component_worker`, which carries the
component's identity into the task, or attach the current span with
`tracing::Instrument::in_current_span`.
[Keep background work owned](#keep-background-work-owned) explains how to own
and join such tasks. Writing a component ID into the message text does not
label the message.

Your application can read the captured history.
`DrasiLib::subscribe_component_logs_by_name` (or `_by_id`) returns a
component's most recent messages, up to a
[per-component limit](../../../docs/reference/telemetry.md#logs), together
with a live receiver. Its
first argument is its role, a `ComponentRole`. A Continuous Query runs as a
continuous model: use `ComponentRole::ContinuousModel` for `low-stock` and
`ComponentRole::Reaction` for `alerts`. A role that does not
match the component is rejected. The receiver buffers 256 messages; a receiver
that falls further behind receives `RecvError::Lagged` from `recv()` and then
continues with the oldest message still buffered. The history holds only
messages that pass the runtime's filter, which in Stockroom means warnings and
errors unless you change `RUST_LOG`. It is kept in memory for diagnosis; it is
not an audit log.

<a id="enable-observability-in-your-application"></a>

#### Enable observability in your application

Logs describe what one component did. *Traces* follow one change through the
graph, from the source that published it to the reaction that handled it, and
*metrics* count and time the work. Drasi records traces and metrics only when
you select a *telemetry profile*, and it never exports them itself: your
application supplies the OpenTelemetry tracer, the metrics recorder, and the
endpoints that serve them.

| Profile | Records |
|---|---|
| `TelemetryProfile::Off` (default) | No traces or metrics; logging is unaffected |
| `TelemetryProfile::Basic` | Spans for publishing, processing, and handling each change, for bootstrap and scheduled work, and for lifecycle and control operations; component, source, queue, query, and reaction metrics |
| `TelemetryProfile::Debug` | Everything in Basic, plus detailed query spans (input and output preparation, evaluation, commit, finalization), pipe sends and acknowledgements, and output confirmation |
| `TelemetryProfile::Persistence` | Everything in Basic, plus query commit durations, outbox and live-result sizes, and reaction deduplication, gap and recovery counters; not Debug's spans |

Start with `Basic`, and switch to `Debug` while you investigate a problem. The
[observability example](../../../examples/lib/observability/src/main.rs) is a complete
host: with Podman running, `make observability-demo` in the `drasi-core`
checkout starts it with a local Jaeger and a metrics dashboard
([demo guide](../../../examples/lib/observability/README.md)). Its environment
variables, such as `TELEMETRY_PROFILE`, configure the example, not `DrasiLib`.
A host sets up telemetry in six steps:

1. **Add dependencies.** Enable the `otel-context` feature of `drasi-lib`, and
   use the `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp` and
   `tracing-opentelemetry` versions it is built against. For metrics, add a
   recorder for the `metrics` facade, such as `metrics-exporter-prometheus`.
   The example's [manifest](../../../examples/lib/observability/Cargo.toml)
   lists a working set, and the [telemetry reference](../../../docs/reference/telemetry.md)
   the settings. A host that exports only metrics needs neither OpenTelemetry
   nor the feature.
2. **Create the exporters.** Build an OpenTelemetry `SdkTracerProvider` with
   your span exporter and service name. Create the metrics recorder and wrap it
   in one `MetricRegistrationContext`, shared by every instance that uses that
   recorder; Drasi registers metrics through the context, so the recorder need
   not be installed globally. With `metrics-exporter-prometheus`,
   `PrometheusBuilder::build_recorder()` creates the recorder; serve its
   handle's `render()` output from your own `/metrics` endpoint, because
   creating the recorder starts no server.
3. **Install one subscriber before building any instance.** Combine the
   `ComponentLogRuntime` layer from [Set up logging](#set-up-logging) with a
   `tracing_opentelemetry` layer that uses a tracer from your provider. Give the
   OpenTelemetry layer its own filter that passes Drasi's operation spans:
   spans whose target is `TELEMETRY_TARGET` (`"drasi::telemetry"`) and whose
   name your settings allow, `settings.resolve()?.allows_span(name)`.
4. **Configure each instance.** Create
   `TelemetryOptions::new(TelemetrySettings::new(TelemetryProfile::Basic))`, then
   add `with_context_adapter(Arc::new(OpenTelemetryContextAdapter))`, which
   carries trace context from one component to the next, and
   `with_metric_context(...)`. Pass the options to the builder's
   `with_telemetry`, together with `with_component_logging` and an instance ID
   from `with_id`. Spans and metrics carry that ID as `instance_id`, and the
   default is `"drasi-lib"`, so give each instance its own. If the profile
   records metrics and the options have no metric registration context,
   `build()` fails with `invalid telemetry settings`. For traces alone, use
   `TelemetrySettings::new(profile).with_metrics(false)`; for metrics alone,
   `with_tracing(false)`.
5. **Verify.** Submit a change that produces a query result. Its trace contains
   `source.publish`, `query.process`, and `reaction.handle`, and metrics such as `drasi.component.calls` are
   labelled with `instance_id`, `component_id`, `component_role` and
   `component_kind`. Stockroom's `low-stock` has role `continuousModel` and kind
   `drasi.continuous-model/query`; a component built without a factory has kind
   `none` in metrics. Operation spans also carry the kind string as
   `component_kind`. An input that arrives with
   W3C trace context, which the example's HTTP source accepts, continues the
   sender's trace. Metrics are never sampled, so they keep counting when
   sampling drops a trace.
6. **Shut down in order**, on error paths too. Stop inputs and await
   `shutdown()` on every instance. Then await `PluginSpanCollector::shutdown`,
   if you use one, and `ComponentLogRuntime::shutdown`. Finally shut down the
   tracer provider: `SdkTracerProvider::shutdown` blocks while it exports the
   remaining spans, so call it through `tokio::task::spawn_blocking`. Instance
   shutdown never shuts down a log runtime or span collector, because other
   instances may share them.

Components built with the
[plugin SDK](../../../components/plugin-sdk/README.md),
whether loaded from a library or registered through the Host SDK, record their
internal spans separately. To export those too, wrap your batch span processor
in `OpenTelemetrySpanProcessor::new(processor, sampler)`. Register a clone with
the provider through `with_span_processor` and its `sampler()` through
`with_sampler`, give another clone to `PluginSpanCollector::new`, and add the
collector with `TelemetryOptions::with_plugin_span_collector`. Root sampling
other than recording every trace (`TelemetrySettings::with_sampling`) needs
`TelemetrySampler` around your provider's sampler;
`OpenTelemetrySpanProcessor::sampler()` returns one. The
[telemetry reference](../../../docs/reference/telemetry.md) describes every
span and metric, and [shared telemetry](../../../docs/reference/telemetry.md#plugin-metrics)
covers the plugin requirements.

#### Follow pressure and progress

Pressure shows first in queues. With metrics enabled, each queue that supports
these measurements reports `drasi.queue.depth`, `drasi.queue.depth_max`,
`drasi.queue.blocked_enqueues`, and `drasi.queue.drops`, and
`drasi.queue.edge_info` names the graph edges the queue serves. Queries also
keep in-process counters that need no exporter:
`get_continuous_model_output_metrics_by_name`. Useful Stockroom signals include:

| Signal | What to investigate |
|---|---|
| Input pressure grows | Query or storage throughput, a blocked downstream branch, or a stopped subscriber |
| The query advances but alerts do not | The reaction's connection and lifecycle, whether it is retrying a delivery, and its completion |
| Retained history approaches capacity | The slowest required subscriber and its handled position |
| Startup waits indefinitely | Missing readiness, a failed resource acquisition, or an unfinished bootstrap |
| A replacement does not settle | Cleanup of the old object, stale handles, resource dependencies, or recovery obligations |

`DrasiLib::continuous_model_progress_metrics()` reports, for each ready query, the
input it has committed and the output it has produced. The call is synchronous
and performs no storage or network I/O, so you can make it from an OpenTelemetry
observable-instrument callback. It installs no exporter or meter provider.

| Field | Meaning |
|---|---|
| `input_sequences` | The committed logical position for each source or stream; not a receipt for incoming data or a count of results |
| `output_sequence` | The position of the produced results, at least as recent as the reported input; not an acknowledgement from a destination |
| `persistent` | Whether both input and output progress are stored persistently |
| `component_generation`, `component_operation`, `output_generation`, `config_hash` | Which object, operation, output state, and configuration the measurement describes |

An input that the query filters out advances input progress but not output
progress. Queries that are not ready, are stopped, or do not support progress
are left out, never reported as zero. A terminal graph or a failed read returns
an error; report that error rather than a zero or an earlier sample. Drasi
Server can export these values for you; see its
[telemetry reference](https://github.com/drasi-project/drasi-server/blob/29ff787a28717bc760df9840d1f2264026a75263/docs/telemetry-configuration.md).

Progress alone does not show that a workload has finished. To show that a
finite workload is complete:

1. Stop accepting input, and account for scheduled work that has not run yet.
2. Record the last input that each relevant source accepted.
3. Wait until every required query reports that input as committed.
4. Confirm that each destination has recorded all output up to the resulting
   `output_sequence`, and finish writing any capture.

Take final snapshots only after these steps. Quiet output, matching record
counts, and a flushed log do not prove them. Counters from unrelated producers
cannot be compared either, because one input need not produce one output. If
your sources and destinations cannot report these positions, this procedure
cannot show completion.

Profiling metadata (`drasi_lib::profiling`) records the elapsed time between
stages: source to query, evaluation, output dispatch, and destination
completion. The intervals include queueing and storage, so they are not CPU
time, and a missing timing is unknown rather than zero. A source records
profiling metadata only when it sets its timestamps; the metadata neither
instruments a custom source nor writes the measurements anywhere.

A graph that ingests telemetry can receive the telemetry it exports. Mark
exported records with the attribute `SOURCE_ORIGIN_ATTRIBUTE`
(`"drasi.source.origin"`) set to `SOURCE_ORIGIN_DERIVED` (`"derived"`), both in
`drasi_source_otel`, and drop marked records at the ingesting source. The
[OpenTelemetry source](../../../components/sources/otel/CONFIGURATION.md)
drops them by default (`rejectDerived`).

#### Expose metadata without exposing secrets

Factories and schema descriptors let tools discover what a component accepts
before it starts. They do not validate data: a human-readable schema
description does not check incoming bytes, so keep validating records in code
([Validate custom records](#validate-custom-records)).

Two descriptor settings make inspection precise.
`ComponentDescriptor::with_plugin_identity` records which plugin provided a
component, including its kind, and `with_continuous_query` marks a continuous
model as a Continuous Query. A plugin that implements a query sets
`Capabilities::continuous_query` to `true`; Stockroom's reorder-priority model
leaves it false because it computes without a query language.
Use `is_continuous_query()` when selecting queries
in inspection, as Stockroom does in Chapter 17. Events, logs and graph nodes
report the component's role and kind; the query flag does not change its role. A host
that reports the resources a component uses, with
`GraphControl::observe_resources`, passes the resource handles themselves:
Drasi never infers sharing from matching names or paths. Each report is
complete and replaces the previous one, so an empty report removes every
resource reported earlier.

To discover data, await `DrasiLib::get_source_schema_by_name` (or
`get_source_schema_by_id`) or `graph_schema`. Database sources that
support schema discovery report the tables, fields, and types they have
captured, not their factory's configuration schema, and you can read the schema
while the source waits for data. A source without schema support reports none.
A failed read, or a read of a removed source, returns an error, and a schema
read from one generation never describes its replacement.

Configuration snapshots can contain secret values even when topology
inspection is safe to expose. Protect administrative endpoints, configuration
exports, logs, and key material according to what they contain. A credential
provider supplies your application's credentials for external systems; it does
not authenticate callers of your application's own control API.

**Summary.** Diagnose from the running graph's observed state and the component
that reported a failure, configure logging and telemetry deliberately, and
measure progress at the component that can prove it. Stockroom has a processing
pipeline and the information needed to diagnose it. The next chapter connects
it to a database and a webhook.

### 9. Connect external systems

So far Stockroom reads a file and its plugins are packaged HTTP endpoints. In
this chapter it reads products from a PostgreSQL table and posts low-stock
changes to a webhook, and you write no change-capture or delivery code: a
**graph definition** names the plugins and their settings, and DrasiLib builds
the graph from it. At the end you will have Stockroom following a real
database, with a database-free test of the same definition.

#### Describe Stockroom as a graph definition

A graph definition is one YAML document that names each component, the
**kind** (the registered factory) that builds it, its settings and what it
reads. Stockroom's is [connect.yaml](stockroom/connect.yaml):

```yaml
# Stockroom reads products from PostgreSQL and posts low-stock changes to a webhook.
version: 1
sources:
  inventory:
    kind: drasi.source/postgres-changes
    bootstrap:
      provider: inventory-snapshot
    config:
      host: localhost
      port: 5433
      database: stockroom
      user: postgres
      publication: stockroom
      tables: [Product]
bootstrapProviders:
  inventory-snapshot:
    kind: drasi.bootstrap-provider/postgres-snapshot
    config:
      host: localhost
      port: 5433
      database: stockroom
      user: postgres
      tables: [Product]
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    inputs: [inventory]
    config:
      query: >-
        MATCH (p:Product) WHERE p.quantity < p.minimum
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  webhook:
    kind: drasi.reaction/http
    inputs: [low-stock]
    config:
      url: http://127.0.0.1:9082/reorders
      timeoutMs: 5000
      onPermanentFailure: stall
```

Each section holds the components of one role, keyed by name:

- `inventory` is the PostgreSQL source. It follows the database's logical
  replication stream and publishes each committed row change of the `Product`
  table as a graph change: the row becomes a node labelled `Product` whose
  properties are its columns.
- `inventory-snapshot` is a **bootstrap provider**: it reads the table once
  and supplies its current rows. The source names it in `bootstrap`, so a query
  that subscribes to the source starts from the table's contents and then
  follows its changes.
- `low-stock` is the query of Chapter 1. A query is a continuous model like any
  other: its kind is `drasi.continuous-model/query`, and `inputs` names the components
  it reads.
- `webhook` is the HTTP reaction of [Chapter 5](#send-changes-to-a-webhook),
  with the same settings.

`config` holds the plugin's own settings, which DrasiLib checks against the
schema the plugin publishes. The document names no component ID, port, stream
or connection. DrasiLib assigns them, and fills in the settings a plugin marks
as derived from the graph, such as the source's output `stream`. The
[graph definition reference](../../../docs/reference/graph-definition.md)
lists every section and field. Chapter 17 uses definitions to save and restore
a whole application.

#### Register the plugins the definition names

A kind names a factory, so the factories must be registered before DrasiLib can
build the graph. Each plugin crate exports its factories as a `plugin()`
definition, and Stockroom links the three it uses
([connect.rs](stockroom/src/connect.rs)):

<!-- excerpt: stockroom/src/connect.rs#connect-factories -->
```rust
/// Registers the integrations Stockroom links: the PostgreSQL source and
/// snapshot provider, and the HTTP reaction.
fn register_integrations(factories: &mut FactoryRegistry) -> anyhow::Result<()> {
    for plugin in [
        drasi_source_postgres::plugin()?,
        drasi_bootstrap_provider_postgres::plugin()?,
        drasi_reaction_http::plugin()?,
    ] {
        PluginLibrary::from_definition(plugin)?.register_factories(factories)?;
    }
    Ok(())
}
```

`PluginLibrary::from_definition` checks a linked plugin exactly as it checks a
library loaded from disk ([Chapter 19](#load-trusted-code-at-the-host)), and
`register_factories` adds its factories to the registry under their kinds.
Stockroom's `factories()` starts from `FactoryRegistry::standard()`, which
holds the built-in kinds, and adds the query plugin's `drasi.continuous-model/query`,
these three integrations and Stockroom's own plugin, which Part V writes.
Linking a plugin needs only its crate in `Cargo.toml`; the starter's `plugins`
feature selects them.

The builder takes the factories and the definition. `stockroom` is Stockroom's
own plugin, which Part V writes; until then, read it as one more linked
plugin:

<!-- excerpt: stockroom/src/connect.rs#connect-builder -->
```rust
async fn build(
    definition: GraphDefinition,
    stockroom: Arc<PluginLibrary>,
) -> anyhow::Result<DrasiLib> {
    let factories = factories(&stockroom)?;
    let plugins = provider_plugins(stockroom)?;
    Ok(DrasiLib::builder()
        .with_id("stockroom")
        .with_component_logging(crate::component_logging()?)
        .with_component_factories(factories)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(resources(&plugins)?)
        // The same name and settings give a component the same ID in
        // every run, so the source finds its replication slot again.
        .with_predictable_component_ids(true)
        .with_definition(definition)
        .build()
        .await?)
}
```

`provider_plugins` collects the plugins that supply resources rather than
components: index stores, secret stores and identity providers. A provider
registry, passed with `with_provider_registry`, lets a definition name those
resources by kind; [Chapter 24](#24-write-services-and-providers) writes one.
`with_management_resources` supplies the standard resources a definition can
use, such as the in-memory store that holds the query's state. The Host SDK's
`HostManagementResources` provides them, built by `resources(&plugins)` from
the same plugins.

`with_predictable_component_ids(true)` is there for the source. The PostgreSQL
source keeps a replication slot in the database, named from its component ID,
so its ID must be the same in every run, and DrasiLib refuses the definition
when it cannot be. A predictable ID is derived from the instance ID, the
component's name, its kind and the settings its state depends on, so the
source finds its slot again after a restart.
[Let the library assign component identities](#let-the-library-assign-component-identities)
covers the choice in full.

#### Try it: follow a PostgreSQL table

This lesson needs [Podman](https://podman.io/docs/installation) to run
PostgreSQL in a container; on macOS and Windows, start its virtual machine with
`podman machine init` and `podman machine start` first. The commands are
tested on Linux and macOS.

1. Start PostgreSQL 16 with logical replication on port 5433, so that it does
   not collide with a server you may already run on 5432:

   ```sh
   podman run --rm -d --name stockroom-postgres -p 5433:5432 -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=stockroom docker.io/library/postgres:16-alpine -c wal_level=logical
   until podman exec stockroom-postgres pg_isready -q -h 127.0.0.1 -U postgres; do sleep 1; done
   ```

   `POSTGRES_HOST_AUTH_METHOD=trust` lets any local client connect without a
   password. Use it only for this throwaway container.

2. Create the `Product` table with one product, and a publication of its row
   changes:

   ```sh
   podman exec -i stockroom-postgres psql -U postgres -d stockroom <<'SQL'
   CREATE TABLE "Product" (sku text PRIMARY KEY, quantity integer NOT NULL, minimum integer NOT NULL);
   INSERT INTO "Product" VALUES ('bolts', 8, 5);
   CREATE PUBLICATION stockroom FOR TABLE "Product" WITH (publish = 'insert, update, delete');
   SQL
   ```

   The quoted name keeps the table's capital letter, so its rows carry the
   label `Product` that the query matches.

3. In a second terminal, start the webhook receiver from your copied Stockroom
   directory with `python3 webhook_receiver.py`, as in Chapter 5.

4. Run Stockroom with the definition:

   ```sh
   cargo run --locked --features plugins -- definition connect.yaml
   ```

   Wait for `Ready: running connect.yaml. Ctrl-C stops.`

5. Lower the stock in the database:

   ```sh
   podman exec stockroom-postgres psql -U postgres -d stockroom -c "UPDATE \"Product\" SET quantity = 3 WHERE sku = 'bolts'"
   ```

   The receiver prints the query's addition:

   ```text
   delivery 0969ddd4-9a26-8507-bfc5-8ab5e11e24be/out/1797197595509409/1.0
   {"after": {"quantity": 3, "sku": "bolts"}, "effectiveFrom": 1797197601256, "element": {"kind": "node", "labels": ["Result"]}, "identity": {"id": "5aeb35192856b055", "namespace": "drasi.output/f1a8e343dabbe3e3e1c7102630280cca76f40f7e9d2f406b90154029cd75c896"}, "operation": "ADD", "output": {"alias": "low-stock", "component": "0969ddd4-9a26-8507-bfc5-8ab5e11e24be", "port": "out"}, "sequence": 1, "timestamp": "2026-12-13T21:33:21.256296+00:00"}
   ```

   The query's component ID is the same in every run, because it is
   predictable; the incarnation and the times differ.

6. Set the quantity back to 8 with the same command. The receiver prints a
   `DELETE` with the row as `before`.

**Try it.** Insert a second product that is already below its minimum:

```sh
podman exec stockroom-postgres psql -U postgres -d stockroom -c "INSERT INTO \"Product\" VALUES ('washers', 1, 4)"
```

The receiver prints an `ADD` for `washers`. Then stop Stockroom with Ctrl-C and
start it again: the new run reads the table through the snapshot, and the
source resumes from its replication slot. Change a quantity once more and the
receiver prints the change. When you have finished, stop Stockroom and the
receiver, and remove the container with `podman stop stockroom-postgres`.

#### Know what the source and the snapshot guarantee

The source's slot is **managed**: the source creates it on its first start and
keeps it across restarts. While Stockroom is stopped, the slot retains the
database's write-ahead log, so when you no longer need a source on a database
you keep, remove the source: every removal erases what a component owns, so
the source drops its slot
([Follow an object from creation to disposal](#follow-an-object-from-creation-to-disposal)). The
[source's configuration](../../../components/sources/postgres/CONFIGURATION.md#slots)
explains slot ownership and the
[server prerequisites](../../../components/sources/postgres/CONFIGURATION.md#server-prerequisites)
a production database needs.

`drasi.bootstrap-provider/postgres-snapshot` reads the table once, in one read-only transaction,
and records no position in the replication stream, so its handover to the
source's live changes is gap-free only while writers are quiet. The paired
provider,
`drasi.bootstrap-provider/postgres-coordinated-changes`, hands its snapshot over to the
source's live changes at an exact position; it needs the source's
`coordinatedSnapshot` and `persistent` settings and durable storage, which
[Chapter 11](#11-join-snapshots-to-live-input) introduces.

The HTTP reaction behaves as in Chapter 5: one attempt per delivery, retries
decided by the graph, and `onPermanentFailure` for a change the receiver
rejects. Stopping the receiver while Stockroom runs shows the same retry and
recovery.

This container trusts every local connection. A real database needs a
password, which a definition never holds as a literal: write
`password: ${secret:inventory-password}` and supply the secret from a secret
store ([Resolve credentials and secrets explicitly](#resolve-credentials-and-secrets-explicitly));
[Chapter 24](#try-it-read-the-database-password-from-a-secret-store) runs this
definition with a password from Stockroom's own secret store. The
[plugin catalogue](../../../docs/reference/plugins.md) lists the other sources,
bootstrap providers and reactions, with every kind.

#### Test a definition without a database

A definition can be checked without the systems it names. Building the
instance compiles the definition against the registered factories and checks
every setting, without connecting to anything. The starter's tests build every
definition the book runs this way, and run `connect.yaml` with the database
source replaced by an application source and the webhook pointed at a local
receiver:

```sh
cargo test --locked --features plugins connect
```

The test changes the definition in Rust before building the instance: it
replaces the `inventory` entry with `kind: drasi.source/application`, supplies that
component's constructor with `with_application_component`
([Chapter 17](#describe-the-application-as-a-graph-definition)), inserts a
low-stock product through it, and checks the body the reaction posts.

**Summary.** A graph definition names each component's kind, settings and
inputs, and DrasiLib builds the graph from it with the factories you register.
Stockroom follows a PostgreSQL table through the PostgreSQL source and its
snapshot provider and notifies a webhook through the HTTP reaction, with no
integration code of its own. A source that keeps state in an external system
needs a stable ID, and a snapshot without a handover position is exact only
while writers are quiet. The next part makes processing survive a restart.

## Part III - Make processing recoverable

This part develops one complete restartable Stockroom. Run the full path first,
then follow its storage, bootstrap, replay, and completion boundaries through
the next chapters. The same `inventory.json` remains your input; the application
adds SQLite capture, persistent query storage, and retained alert output.

### 10. Make query state durable

Stockroom can rebuild its current inventory from the file, but that does not
restore query history, scheduled work, or unfinished alerts. This chapter adds
persistent query state; the following chapters protect input and output across
recovery. At the end of this chapter Stockroom will keep its query state in
RocksDB and reopen it after a restart.

All bindings in this part use `INSTANCE`, defined in `persistence.rs` as
`"stockroom-persistent"`, and `GRAPH`, `ComponentBatch::GRAPH_ID`, the identity
of the graph inside `DrasiLib`. The instance builder, query recovery scope, delivery
scope, and alternative admission/progress examples use that same identifier.
The memory and managed lessons have their own instance namespaces.

#### Run the complete restartable path

Restore the original product at quantity 8. From your copied project, run:

```sh
cargo run --locked --features persistence -- --state ./state/stockroom
```

This feature builds SQLite and RocksDB and needs the native-build tools listed
in Chapter 1. The first build is longer; later runs reuse it.
Stockroom reports what it restored and then waits:

```text
Starting persistent Stockroom in ./state/stockroom.
Saved reorders: []
No pending alerts in the output journal at open.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
```

Change quantity to 3 and save. The query's low-stock row reaches the alert
reaction, which saves it as a reorder:

```text
Saved reorder changes through query sequence 1.
Saved reorders: [{"sku":"bolts","quantity":3}]
```

Use Ctrl-C, then run the **same command with the same directory** again.
The query reopens its saved state, and the reaction reports the reorder it
saved: `Saved reorders: [{"sku":"bolts","quantity":3}]`. The outgoing journal
has no outstanding deliveries, so Stockroom reports
`No pending alerts in the output journal at open.` and waits for edits rather
than for an event that may never arrive.

Use Ctrl-C, restock the product to 8 while the application is stopped, then
restart it. The file synchronization step compares the file with the saved
database rows and submits the changed quantity. The query still holds the
low-stock row from before the restart, so it retracts it, and the reaction
removes the reorder:

```text
Saved reorder changes through query sequence 2.
Saved reorders: []
```

**Lifecycle check.** While this persistent lesson is applying an edit, press
Ctrl-C. Its signal receiver remains owned while admitted work completes, and
healthy processing is quiesced before terminal cleanup. A failed or timed-out
cleanup is reported; it does not authorize another owner of the state directory.

The implementation is [persistence.rs](stockroom/src/persistence.rs):

```mermaid
flowchart LR
    File["inventory.json"] --> Sync["Apply changed products through the SQL endpoint"]
    Sync --> SQLite["SQLite source plugin and transaction journal"]
    SQLite --> Query["Query, checkpoints and outbox"]
    Query --> Journal["Persistent QoS output"]
    Journal --> Reorder["Transactional reorder state and completion"]
```

This is the whole pipeline, not a query backend substituted into an otherwise
volatile source. The SQLite source is the standard
[SQLite source plugin](../../../components/sources/sqlite/README.md),
linked into the application and registered with the instance. It captures the
committed changes made through its own connection, and its authenticated REST
API is the way to write to that connection. The file synchronization step reads
the saved rows and sends all changed products as one `/api/sql` request, which
the source runs as one SQL transaction; it does not implement change capture
itself. Write through the source while it is running. Independent SQLite
connections do not run this connection's capture hooks.

Register both SQLite plugins, the source and its paired bootstrap provider,
with the instance's factory registry:

<!-- excerpt: stockroom/src/persistence.rs#sqlite-plugins -->
```rust
let mut factories = FactoryRegistry::standard();
PluginLibrary::from_definition(drasi_source_sqlite::plugin()?)?
    .register_factories(&mut factories)?;
PluginLibrary::from_definition(drasi_bootstrap_provider_sqlite::plugin()?)?
    .register_factories(&mut factories)?;
let source_factory = factories
    .get_by_name(drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS, Some("1"))?
    .clone();
let bootstrap_factory = factories
    .get_by_name(
        drasi_bootstrap_provider_sqlite::SQLITE_COORDINATED_BOOTSTRAP,
        Some("1"),
    )?
    .clone();
```

The source uses the journal factory, `drasi.source/sqlite-replay-transactions`, with
`coordinatedSnapshot: true`. `initSql` creates the `Product` table on every
connection the source opens, including the snapshot connection. The REST token
is a secret: the configuration refers to it, and a secret-store resource in the
same batch resolves it. This lesson generates a new token and a free loopback
port on every start; a real application keeps both in its own configuration.

<!-- excerpt: stockroom/src/persistence.rs#sqlite-source -->
```rust
let port = std::net::TcpListener::bind("127.0.0.1:0")?
    .local_addr()?
    .port();
let mut source = source_factory.specification_from_config(
    component_id(758),
    serde_json::json!({
        "stream": "inventory/out",
        "path": directory.join("inventory.sqlite"),
        "tables": ["Product"],
        "initSql": PRODUCT_TABLE,
        "coordinatedSnapshot": true,
        "maxJournalTransactions": 128,
        "maxJournalBytes": 8 * 1024 * 1024,
        "maxTransactionChanges": limits.max_changes,
        "maxTransactionBytes": limits.max_bytes,
        "maxTransactionDurationMs": limits.max_duration_ms,
        "maxSqlBytes": 65536,
        "commandCapacity": 8,
        "outputCapacity": 8,
        "shutdownTimeoutMs": 5_000,
        "pageSize": limits.max_changes,
        "restApi": true,
        "restPort": port,
        "sqlApi": true,
    })
    .into(),
)?;
let token: String = rand::thread_rng()
    .sample_iter(&Alphanumeric)
    .take(32)
    .map(char::from)
    .collect();
let secrets_id = ResourceId::try_new("inventory-secrets")?;
source.configuration.insert(
    "authToken".into(),
    ConfigurationValue::Reference {
        resource: secrets_id.clone(),
        key: "secret:inventory-token".into(),
        secret: true,
    },
);
// The source's progress is its own port view: the graph keeps it from
// the progress its subscribers save, so it names no query here. The
// view is persistent, so it also keeps the incarnation the graph
// assigns the source's durable output.
let view_id = ResourceId::try_new("inventory-view")?;
source
    .dependencies
    .insert("source_progress".into(), vec![view_id.clone()]);
let progress_id = ResourceId::try_new("inventory-progress")?;
let bootstrap = bootstrap_factory
    .specification_from_config(component_id(760), serde_json::json!({}).into())?;
let inventory = InventoryClient {
    client: reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()?,
    url: format!("http://127.0.0.1:{port}/api/sql"),
    token: token.clone(),
};
```

The source's `source_progress` dependency names its **port view**: the
graph's record of the positions the source's subscribers have saved. The
source resumes from it after a restart, and
[Chapter 11](#subscribe-restart-and-catch-up) shows how subscribers share it.

The application talks to the source through a small client for the SQL
endpoint:

<!-- excerpt: stockroom/src/persistence.rs#inventory-client -->
```rust
/// The inventory source's authenticated SQL endpoint. Each request runs in
/// one SQLite transaction on the source's own connection.
struct InventoryClient {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl InventoryClient {
    async fn sql(&self, request: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .json(&request)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        ensure!(
            status.is_success(),
            "inventory SQL failed with {status}: {body}"
        );
        Ok(serde_json::from_str(&body)?)
    }

    async fn query(
        &self,
        sql: &str,
    ) -> anyhow::Result<Vec<serde_json::Map<String, serde_json::Value>>> {
        let mut response = self
            .sql(serde_json::json!({ "query": { "sql": sql } }))
            .await?;
        Ok(serde_json::from_value(response["rows"].take())?)
    }

    async fn execute(&self, statements: Vec<serde_json::Value>) -> anyhow::Result<()> {
        self.sql(serde_json::json!({ "execute": statements }))
            .await?;
        Ok(())
    }
}
```

<!-- excerpt: stockroom/src/persistence.rs#apply-file -->
```rust
let mut current = BTreeMap::new();
for row in self
    .inventory
    .query("SELECT sku, quantity, minimum, warehouse FROM Product")
    .await?
{
    let product: Product = serde_json::from_value(serde_json::Value::Object(row))?;
    current.insert(product.sku.clone(), product);
}
if current == desired {
    self.last_file = Some(desired);
    return Ok(false);
}
let mut statements = Vec::new();
for (sku, product) in &desired {
    ensure!(
        product.payload.is_none(),
        "persistent inventory expects plain products"
    );
    if current.get(sku) != Some(product) {
        statements.push(serde_json::json!({
            "sql": "INSERT INTO Product(sku,quantity,minimum,warehouse) VALUES(?,?,?,?)
                 ON CONFLICT(sku) DO UPDATE SET quantity=excluded.quantity,
                 minimum=excluded.minimum, warehouse=excluded.warehouse",
            "params": [sku, product.quantity, product.minimum, product.warehouse],
        }));
    }
}
for sku in current.keys().filter(|sku| !desired.contains_key(*sku)) {
    statements.push(serde_json::json!({
        "sql": "DELETE FROM Product WHERE sku=?",
        "params": [sku],
    }));
}
// One request is one SQLite transaction: the query sees all of these
// changes as a single source transaction, or none of them.
self.inventory.execute(statements).await?;
```

The file remains a sampled current-state input. Saves missed between reads
are not retained history. Once its changes commit in SQLite, the source journal
retains them until the query's committed progress covers them.
The downstream state and handling survive process restart; disk loss and
remote supplier effects require separate designs.

Startup reports the output journal's pending count **before enabling delivery
to the alert reaction**. `Saved reorders` is read from the reaction's own
transaction owner, independently of the query's results. A query can already contain
a low-stock row while its reorder is still awaiting handling.

The `--state` lesson accepts the original product fields. Keep optional
normalization payloads in `encoded-inventory.json`; this path deliberately
stores plain product rows. Invalid input stops this transactional path with
an explicit error; correct the file and reopen the same state directory.

#### Name the state that must survive

```mermaid
flowchart LR
    Input["Retained input"] --> Query["Query state and input checkpoint"]
    Query --> Output["Live results and query outbox"]
    Output --> Journal["Outgoing journal"]
    Journal --> Reaction["Reaction state and completion"]
    Config["Saved application definition"] -. reconstructs owners .-> Query
```

These stores answer different questions. Query indexes describe the graph and
evaluation state. A checkpoint says which input an owner committed. Live
results give a reaction's snapshot input its starting contents; an outbox
retains output. A reaction's completion record says what that reaction
finished. Saved configuration describes which
owners to reconstruct.

Saving one does not save the others. In particular, a persistent checkpoint
beside a volatile result view is not a recoverable reaction: after restart it
can skip work whose materialized state disappeared.

#### Select a state store

The first example uses `InMemoryStateStore`. The starter's optional
`persistence` feature already selects this backend:

```toml
drasi-state-store-rocksdb = { path = "../drasi-core/components/state-stores/rocksdb" }
```

For a separate illustration, construct a state store with an application-owned
directory. The runnable `--state` lesson derives its paths from the supplied state
directory; do not switch it to this illustrative `./stockroom-state` path on reopen:

<!-- illustration: state-store-plugin -->
```rust
use drasi_core::graph::StateStore;
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};

let budget = RocksDbMemoryBudget::from_total_budget_bytes(128 * 1024 * 1024)?;
let provider: Arc<dyn StateStore> = Arc::new(
    RocksDbGraphStateStore::new(
        "./stockroom-state",
        RocksIndexOptions::new(false, false, budget),
    ),
);
```

The options select archive support, direct I/O, and the shared memory
budget. Set archive support to `true` when the historical version functions
from Chapter 3 require it. Cloning a budget shares its underlying cache and
write-buffer resources; constructing independent budgets does not.

The running lesson uses the store together with SQLite's coordinated
bootstrap and retained source transactions. Keep those owners together when
adapting it. Replacing only the file lesson's query state store would leave its
volatile source sequence and comparison state unrecoverable.

Stockroom constructs its persistent query directly. The running query
combines scope, transaction mode and the bound progress owner. `limits` is the same `SourceTransactionLimits` used
by SQLite; the source's paired bootstrap and progress bindings are explained in
[Chapter 11](#follow-stockrooms-sqlite-source).

<!-- excerpt: stockroom/src/persistence.rs#persistent-query -->
```rust
let query = PluginQuery::new(
    component_id(757),
    LOW_STOCK,
    "low-stock/out",
    &QueryExecutionSettings {
        source_transactions: Some(limits),
        ..Default::default()
    },
    provider.clone(),
)?
// The query commits its source positions in its own progress; the
// source's port view reads them from there.
.with_dependency("source_progress", progress_id.clone());
```

Keep the instance scope, graph ID, query ID, output stream, and storage directory
stable across reconstruction. A different instance should use its own storage
namespace. `with_id` alone does not partition every externally supplied
store's filesystem path.

Because its state survives a restart, a RocksDB query also describes its output
as durable: the output keeps its producer identity and can replay from a
committed position. That is what lets an exactly-once subscriber connect to it
([Chapter 5](#declare-what-a-component-guarantees)); an in-memory query's
output is volatile.

A state store supplies `IndexBundle`: the index set, transaction
owner, supported checkpoint/live-result/outbox writers, durability evidence,
and asynchronous cleanup. Two writers using the same filename or a matching
transaction label are not necessarily participants in one transaction.

Component identity and storage location are separate. A `StorageScope` chooses
an application's storage namespace; a component's immutable ID selects its
state within that scope. `StorePartition::named` is available for application
data that does not belong to a component. Use typed partitions rather than
encoding names and UUIDs into interchangeable strings:

<!-- illustration: state-partition -->
```rust
fn component_preferences(id: ComponentId) -> drasi_lib::StorePartition {
    drasi_lib::StorePartition::component(id)
        .in_scope(&drasi_lib::StorageScope::new("stockroom"))
}
```

Changing the component's display name leaves this partition unchanged.
Reusing its former name for a new component does not give the new UUID access
to the original component's state. Backends encode the partition into physical
keys; application code should preserve the typed value and chosen scope.

#### Know what an atomic query commit includes

With a complete atomic state store, query state, the input checkpoint, result
sequence, live rows, and retained output commit together. A failed processing
transaction does not leave a committed input position that skips uncommitted
state.

`QueryOptions` defaults to Strict recovery and Atomic publication. Atomic
publication needs writers that participate in the transaction. The weaker NonAtomic mode
can commit core state before publishing output; incomplete publication then
requires recovery. It is not a way to obtain atomic behavior from an
incomplete state store.

A restarted query restores its maintained results, but **saved results are not
delivery confirmation**. The query plugin tracks its own pending outgoing
handoffs and publishes them again after a restart. That requires the retained
connections and reaction contracts described in the next chapters; it does not
make an arbitrary external action atomic.

#### Choose recovery policy instead of hiding corruption

Strict recovery rejects incompatible configuration, incomplete bootstrap,
missing required history, or inconsistent saved state. That is useful
information: the process cannot truthfully continue from the requested
boundary.

AutoReset permits rebuilding when the applicable contract allows it.
Choose it only when the source can reconstruct the required state and a
rebuild is an acceptable application action. It requires a bootstrap
state store and refuses reset when persistent output has bound durable destinations.
Resolve the destinations and their pending obligations through an explicit
recovery plan; enabling AutoReset is not permission to discard them. It resets
the receiving query for supported reset conditions, not upstream source state.

Query text, language, source/pipeline configuration, joins, mutation semantics,
and output identity can affect recovery identity. A directly constructed
persistent query that reopens with changed settings fails Strict recovery
rather than reading state that no longer matches. Change a query's settings
through its saved configuration instead: the configuration owner plans the
change from the query's fingerprints and rebuilds its state
([Chapter 18](#change-a-components-configuration)). Renaming the query's
storage to get past the failure starts it from nothing and leaves its old state
behind.

#### State a failure boundary

`StorageDurability` reports whether committed data survives a process
restart: Guaranteed, NotGuaranteed, or Unknown. Persistence is that one
capability, with no grades. The RocksDB state store declares process-restart
survival; `syncWrites: true` syncs every commit but declares nothing more.

`RecoveryScope::MemoryLifetime` asks about the current lifetime.
`RecoveryScope::Failure(FailureMode::ProcessRestart)` asks about reconstruction
after process failure. A class name containing "persistent" is not
evidence.

After assembling the relevant owners, add an explicit requirement:

<!-- illustration: recovery-requirement -->
```rust
let requirement = RecoveryRequirement {
    subscriber: component_id(757),
    scope: RecoveryScope::Failure(
        drasi_core::interface::FailureMode::ProcessRestart,
    ),
    guarantees: [
        RecoveryGuarantee::Acceptance,
        RecoveryGuarantee::Replay,
        RecoveryGuarantee::CommittedProcessing,
        RecoveryGuarantee::Publication,
    ]
    .into(),
};
```

Pass it to the batch's `require_recovery`. Its `subscriber` field names one
boundary component and all inputs contributing to it; it does not enroll
unrelated branches as required subscribers.

| Guarantee | Required evidence at that boundary |
|---|---|
| Acceptance | Success returned upstream protects the input for the selected scope |
| Replay | Accepted input can reach this boundary again after interruption |
| CommittedProcessing | Participating state, input progress and output commit together |
| Publication | Committed output reaches recoverable storage before its owner releases it |

For example, a persistent query followed by a volatile outgoing pipe cannot
satisfy process-restart Publication. A memory-only input path cannot establish
process-restart acceptance merely because the query's own indexes are durable.
These are assertions over the constructed contracts, not switches that install
the missing services.

The first in-memory Stockroom does not satisfy this requirement. The runtime checks the constructed contracts
and storage along the selected path. Supply the journals, checkpoint writers,
and retry logic before asserting their guarantees; unknown evidence fails the
stronger requirement.

#### Use other storage services for their intended purpose

A component's own durable key/value state uses the component state service
([`ComponentState`](../../src/graph/component/state.rs); plugins reach
it as `HostServices.component_state`). It is scoped to one component, stored in
a state store, and [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits). Each commit is atomic, and a source's state
can commit together with the input it admits. Erasing disposal deletes it. Use
it for small private state such as projection or cursor data, not as a general
multi-component store.

Durable input history belongs to source admission: a persistent `QosChannel`
with admission recovery, bound to the source's `admission` dependency (see
[Alternative: durable source admission](#alternative-durable-source-admission) below, and a `qos`
resource entry with `admission` recovery for managed definitions). Its positions are journal
positions, not element namespaces. The journal never drops an accepted write:
while it is full, a submission is refused (the network sources' session
protocols answer HTTP 429 or gRPC `RESOURCE_EXHAUSTED`) and the caller retries
it.

A reaction that keeps a view does not store a handled position for DrasiLib:
at every start its snapshot input gives it its inputs' current contents.

An admission journal, query outbox, and configuration store are not
interchangeable. Each proves completion only at its own boundary.

**Summary.** Persistence starts with a complete transaction owner and stable
identity. Strict recovery makes missing or incompatible state visible.
Query durability is necessary but not sufficient: the next step is a correct
initial snapshot and live-input handover.

### 11. Join snapshots to live input

Stockroom's file source begins with the current file. A source with separate
snapshot and live-change interfaces needs a coordinated boundary when loading
initial inventory: a database dump followed by a subscription can miss changes
made between the two, and applying both the dump and those changes can apply a
change twice. At the end of this chapter you will know how a query takes its
initial data from a snapshot and hands over to live changes without a gap or a
duplicate.

**Bootstrap** is that initial load together with its **handover** to live or
replayed input. The component serving the snapshot also reports its **handover
boundary**: the source positions the snapshot covers. The subscriber commits the
snapshot together with that boundary, then processes only input after it.

A query receives its initial data in one of two ways: over bootstrap edges from
other components in the graph, or from a provider object attached to the query
itself. Loaded sources, including database sources, and query
chains use bootstrap edges, so this chapter explains them first. Stockroom's
persistent SQLite lesson pairs a provider node with its source, described in
[Follow Stockroom's SQLite source](#follow-stockrooms-sqlite-source).

#### Connect a bootstrap provider

A **bootstrap provider** is a component that serves snapshots and nothing else.
It has its own execution role, `BootstrapProvider`, the fifth beside Source,
ContinuousModel, Reaction and Service; see
[Use component roles deliberately](#use-component-roles-deliberately). A
provider has no data ports, so it never emits live changes.

Bootstrap data has its own kind of port. **Data ports** carry live envelopes,
and every declared data port must be connected. **Bootstrap ports**
(`PortKind::Bootstrap`) carry only snapshot sessions and may stay unconnected.
A bootstrap input is conventionally named `bootstrap` and a bootstrap output
`snapshot`:

| Component | Data ports | Bootstrap ports |
|---|---|---|
| Bootstrap provider | None | `snapshot` output |
| Source that relays snapshots | `out` | `bootstrap` input and `snapshot` output |
| Query (query plugin) | `in` and `out` | `bootstrap` input and `snapshot` output |

Every source loaded through the Host SDK has both bootstrap ports. A source
written in Rust declares them only when it relays snapshots, as described in
the next section. Reactions serve no snapshots.

A **bootstrap edge** connects a bootstrap output to a bootstrap input. For
`low-stock` to start from existing inventory, two bootstrap edges sit beside the
ordinary data edge:

```text
inventory-bootstrap.snapshot -> inventory.bootstrap    bootstrap edge
inventory.out                -> low-stock.in           data edge
inventory.snapshot           -> low-stock.bootstrap    bootstrap edge
```

Connect a bootstrap edge with the same `connect` call and the same kind of
bounded pipe as a data edge. The graph routes no live envelopes over it.
Instead, it hands each component the pipe ends of its bootstrap edges through
`Component::bind_bootstrap`. Bootstrap edges take part in dependency
ordering and cycle checks, and inspection shows them like data edges.

The graph rejects bootstrap wiring that breaks these rules:

- A component reads bootstrap data on at most one bootstrap input.
- A source's `bootstrap` input accepts at most one provider and nothing else.
- A query bootstraps either from the `snapshot` outputs of producers whose data
  it also consumes, or from one provider connected directly to it, never from
  both.

When a bootstrap edge binds, the graph also compares facts both components
declare: the pairing protocol a provider requires, the source namespace and
element identities it serves, and the kinds of completion the subscriber accepts.
A mismatch leaves that edge unbound and the subscriber reporting a binding failure
until either side changes or the edge is removed; the graph change itself is
accepted and the rest of the graph keeps running. The
[bootstrap provider standard](../../../components/bootstrap-providers/STANDARD.md#binding-checks)
lists the checks.

`BootstrapProviderComponent` turns a `SubscriberBootstrapProvider`, the
interface described in
[Establish the handover before consuming rows](#establish-the-handover-before-consuming-rows),
into a provider node. Its `new(id, factory)` constructor creates a provider for
each session from the session's `BootstrapRequest` and stops it when the session
ends; `shared(id, provider)` serves every session from one provider. The node
declares no bootstrap facts unless you supply them with `with_description`, and
undeclared facts satisfy no requirement. Add a provider node to a
`ComponentBatch` with `component(name, specification, factory)`, where the
factory's `create` returns `ConstructedComponent::bootstrap_provider`. For a
loaded bootstrap library, that factory is the Host SDK's
[`PluginBootstrapNodeFactory`](../../../components/host-sdk/README.md#bootstrap-provider-nodes).

#### Follow one bootstrap session

The subscriber drives each **bootstrap session**. When a query with bound
bootstrap inputs starts, it sends a `BootstrapRequest` upstream as a
[control notification](#use-readiness-and-control-relationships), one bootstrap
edge at a time. The request identifies the session and the query, says whether
the query stores its bootstrap state durably, carries any state this producer
returned to the query in an earlier session, and lists the node and relation
labels the query reads. The labels come from the query text and its input
selections. A query whose middleware or input pipelines can rename labels, or
that matches an unlabeled node or relation, sends no labels, which means
unrestricted. Providers select only the tables, endpoints or collections that
can produce a requested label.

The producer answers on the bootstrap edge to that one query: a begin marker,
the snapshot records, then a completion or a failure with its reason. A
completion carries the handover boundary as `BootstrapWatermark` values and can
carry state for the query to keep. Every message names its session, so the
query ignores messages from a session it no longer waits for.

A source between the provider and the query **relays** the session. It opens its
own session with the provider on its `bootstrap` input, passing on the query's
identity and labels, forwards the records and any failure, and then completes
with its handover boundary: the positions in its own live output that the
snapshot covers. The query commits the snapshot with that boundary and skips the
live changes it covers; later changes are ordinary input.

```mermaid
sequenceDiagram
    participant P as Provider
    participant S as Source
    participant Q as Query
    Q->>S: BootstrapRequest with labels
    S->>P: Request for the same query and labels
    P-->>S: Begin, records, completion
    S-->>Q: Begin and records
    S-->>Q: Completion with the handover boundary
    Q->>Q: Commit snapshot, boundary and state
    S-->>Q: Live changes after the boundary
```

A session does not pause live output, with one exception. A relaying source
that keeps a port view of its subscribers' progress holds its live output on
its very first start, when no subscriber has saved progress for it or
completed a bootstrap, until the first relayed session completes. A source
without a port view, such as the HTTP source, holds nothing.

A source loaded through the Host SDK hands over exactly the watermarks its
provider reports, and a paired provider reports positions in its source's own
output. A snapshot without watermarks, such as an HTTP or SQLite file snapshot,
establishes no cut: a change made while it is read can arrive both in the
snapshot and as live input. Keep writers quiet until such a load finishes, or
order initialization in the application.

A source written in Rust relays with `BootstrapRelay`. Create it with a handover
function that maps the provider's watermarks to the source's output positions.
Bind it in `bind_bootstrap`, return it from `control_handler`, call `hold_live`
on a first start, and await `live_released` before emitting live output.

#### Subscribe, restart and catch up

A producer serves any number of **subscribers**: the queries, continuous models and
reactions connected to its outputs. A component **subscribes** when its edge is
added and **unsubscribes** when the edge is removed. Each subscriber has its own
pipe and its own saved position, so subscribing, stopping, restarting or
unsubscribing one subscriber never restarts, delays or renumbers the producer
for the others. Every source kind works this way; there is no separate shared
mode to configure.

**Subscribe late.** A query added while its source is running is a **late
subscriber**. It gets its own session and its own handover boundary. The other
subscribers keep receiving live changes, and the late subscriber skips the live
changes its snapshot covers. A paired SQLite source pauses its live stream while
it reads a late subscriber's snapshot, because the snapshot and the live writes
share one exclusive lock; the snapshot's transaction deadline bounds the pause.

**Try it.** Run `cargo run --locked -- chain` and lower the quantity to 3, as in
[Chain maintained outputs](#chain-maintained-outputs). When Stockroom prints
`Added low-stock-count while low-stock had 1 row.`, change the quantity from 3
to 2 and save:

```text
low-stock: [{"quantity":2,"sku":"bolts"}]
```

`low-stock` answers as before. The new subscriber on its output took its own
snapshot, and `low-stock` was neither restarted nor asked to send its earlier
output again. Chapter 18's
[live webhook](#add-a-new-alert-destination-while-running) also subscribes to
a running query without restarting it; it receives changes only.

**Restart.** A persistent query that completed its bootstrap takes no fresh
snapshot when it restarts. It sends a *resume* request, with the state it saved,
to each producer that returned state. The producer restores that handover, such
as a paired source's live boundary, and completes without records; replay then
continues after the saved checkpoints. A volatile query instead rebuilds its
view from a fresh snapshot, including removals made while it was stopped.
If its pipes skipped nothing while it was stopped, it keeps its view and
resumes from them instead; that happens when a configuration change restarts
it, because such a restart keeps its pipes on. The table in
[Establish the handover before consuming rows](#establish-the-handover-before-consuming-rows)
lists every starting state.

**Catch up.** A stopped or failed subscriber's pipe is switched off at once, so
it never holds back its producer or the other subscribers, and the producer does
not keep history for it while other subscribers run. A subscriber that a
configuration change restarts or replaces keeps its volatile pipes on while it
is stopped, so what its producers send meanwhile waits for it; the pipes go off
if it does not start again. When a persistent query
returns behind its source, its bootstrap request carries a **catch-up** request:
the position it saved. A database source with a paired provider answers from
its own history, on the returning query's bootstrap edge, while the other
subscribers carry on; the plugin catalogue lists
[how each database source does it](../../../docs/reference/plugins.md#catch-up-and-stopped-history).

A source that can only re-read its single live stream rewinds that stream
instead. Every other subscriber's pipe drops the changes it already delivered,
so the others see each change once, although their new changes arrive later
until the re-read catches up. When the history is gone, only the returning query
is affected: it takes a new snapshot (AutoReset) or fails (Strict). A query that
must never miss changes while it is stopped can read through a durable
[QoS pipe](../../../docs/reference/pipe-qos.md#one-append-multiple-subscribers), which
keeps the changes for it instead of the database.

While every subscriber of a source is stopped, nothing confirms the source's
history. The source then keeps its history only up to its configured limit and
releases the oldest beyond it, so a stopped application cannot fill the
database's disk; a query that returns behind the released history takes a new
snapshot or fails, as above. The limit is each source's own setting, listed
in the [plugin catalogue](../../../docs/reference/plugins.md#catch-up-and-stopped-history).

**Check catch-up at binding.** A query that saves its progress must be able to
catch up. When its source can neither replay its history to that query nor
re-read its live stream, the graph refuses the query's edge with
`CatchUpUnavailable` when it binds, instead of failing later. A memory query
takes a new snapshot when it returns, so it is never refused. For a database
source, connect the paired provider to the source's `bootstrap` input and the
source's `snapshot` output to the query, as in
[Pair separately loaded SQLite components](#pair-separately-loaded-sqlite-components),
rather than attaching the paired provider to the query itself.

**Subscribe on two paths.** A query can be reached by one producer directly and
also through a pass-through continuous model, such as middleware that only maps
changes. Each path keeps its own saved position, delivers each change once and
advances at its own rate.

#### Choose where a query's initial data comes from

| Initial data from | Wiring | Use it for |
|---|---|---|
| Each input's `snapshot` output | `source.snapshot -> query.bootstrap` or `upstream.snapshot -> query.bootstrap` | Sources with providers, and query chains |
| One local provider | `provider.snapshot -> query.bootstrap` as the query's only bootstrap edge | A snapshot for an input that cannot relay one |
| An attached provider object | `QueryBootstrapResource` under the query's `bootstrap` dependency | Inputs without bootstrap edges |

**Bootstrap from an upstream query.** Every query serves its committed results on
its `snapshot` output. Connect `upstream.snapshot -> downstream.bootstrap` beside
`upstream.out -> downstream.in`, and the downstream query starts from the
upstream's current answer. The completion carries the upstream's output cursor
as the boundary, so output covered by the snapshot is skipped. If the upstream's
results do not become ready in time, the session fails. A persistent query
cannot bootstrap from a volatile upstream query. One query can bootstrap from a
relaying source and an upstream query together; it reads their sessions in
turn.

After a restart, a volatile downstream query loads a fresh snapshot of the
upstream's answer. If its pipe skipped nothing while it was stopped, it keeps
its view and resumes from the pipe instead; that happens when a configuration
change restarts it, because such a restart keeps its pipes on. A persistent
downstream query takes no fresh snapshot, and nothing replays the upstream
output it had received but not yet committed, so an abrupt stop can lose that
output. The downstream query detects the loss when the next upstream output
arrives, fails with `graph input logical progress has a gap`, and fails the
same way after every restart. AutoReset does not repair it, because the gap is
found while processing rather than at startup. Keep a chained query volatile
when it must survive an abrupt stop.

The query builder connects these edges itself when bootstrap is enabled,
the query has no local provider, and an input component has a bootstrap output,
as in [Chain maintained outputs](#chain-maintained-outputs), where Stockroom's
`chain` lesson shows a query subscribing late with and without its bootstrap edge.

**Use one local provider.** A provider node connected directly to a query's
`bootstrap` input is that query's **local provider**. It must be the query's
only bootstrap edge, and the query never asks its inputs for snapshots. With the
query builder, name it with `Query::with_bootstrap_provider`
(`bootstrapProvider` in YAML or JSON). Bootstrap must be enabled, the provider
cannot also be a data input, and the builder connects the edge. One provider
node can serve several queries, each over its own edge and session. A local
provider has limits that a relaying source does not:

- A provider that serves a source's element namespace, such as an HTTP or
  SQLite file snapshot, takes that source from the graph: the single source the
  query reads. If the query reads several sources, or none, the edge fails to
  bind.
- A paired provider needs its source's relay, so it cannot be local.
- The query receives only the provider's own watermarks, so a snapshot without
  them gives no cut.

**Attach a provider object.** A query from the query plugin also accepts a
provider without any graph edge, as a `QueryBootstrapResource` bound to its
`bootstrap` dependency:

<!-- illustration: bootstrap-binding -->
```rust
let resource = ResourceId::try_new("low-stock-bootstrap")?;
let query = query.with_dependency("bootstrap", resource.clone());
let batch = batch
    .declare_resource(ResourceSpecification {
        id: resource.clone(),
        purpose: ResourcePurpose::Bootstrap,
        ownership: ResourceOwnership::Borrowed,
        binding: "low-stock-bootstrap".into(),
    })?
    .provide_resource(
        resource,
        ResourceHandle::new(
            ResourcePurpose::Bootstrap,
            Arc::new(QueryBootstrapResource(bootstrap_provider)),
        ),
    )?;
```

`bootstrap_provider` is an `Arc<dyn SubscriberBootstrapProvider>`, such as
DrasiLib's built-in `ApplicationBootstrapProvider`; bind it before the query
starts. The query then bootstraps from it instead of asking its connected
inputs for snapshots. To combine several provider objects, attach one
`CompositeBootstrapProvider`, described in
[Combine initial data from multiple inputs](#combine-initial-data-from-multiple-inputs).

#### Follow Stockroom's SQLite source

Stockroom's persistent lesson does not attach a provider to its query. Its
source, the SQLite plugin's `drasi.source/sqlite-replay-transactions` factory with
`coordinatedSnapshot: true`, coordinates its own initialization: one
`drasi.bootstrap-provider/sqlite-coordinated` provider node is connected to the source's
`bootstrap` input, and `low-stock` has only its ordinary data edge from the
source, which it asks for its initial state. The query saves its progress in
its own `QuerySourceProgress` owner, its `source_progress` dependency. The
source reads its own port view, which the graph keeps from the progress its
subscribers save, so it names no query; its `source_progress` binding names
the index storage that keeps that view across a crash, and with it the
incarnation the graph assigns the source's durable output. A durable source
without that binding fails to start:

<!-- illustration: sqlite-bootstrap -->
```rust
let progress = Arc::new(QuerySourceProgress::new(
    GRAPH,
    component_id(757),
)?);
let progress_id = ResourceId::try_new("inventory-progress")?;
let query = query.with_dependency("source_progress", progress_id.clone());
let batch = query
    .add(ComponentBatch::builder(), "low-stock")?
    .declare_resource(ResourceSpecification {
        id: progress_id.clone(),
        purpose: ResourcePurpose::Checkpoint,
        ownership: ResourceOwnership::Borrowed,
        binding: "inventory-progress".into(),
    })?
    .provide_resource(
        progress_id,
        ResourceHandle::new(
            ResourcePurpose::Checkpoint,
            Arc::new(QuerySourceProgressResource(progress)),
        )
        .with_persistence(true),
    )?
    .component(ComponentName::try_new("inventory-snapshot")?, bootstrap, bootstrap_factory)
    .component(ComponentName::try_new("inventory")?, source, source_factory)
    .connect(
        EdgeDefinition::new(
            endpoint(component_id(760), "snapshot")?,
            endpoint(component_id(758), "bootstrap")?,
        ),
        Box::new(BoundedPipeConfig { capacity: 8 }),
    );
```

`source` and `bootstrap` are the specifications built from the registered
factories in the companion: the source's file path, the Product table, source
journal limits and operation/cleanup bounds, and an empty configuration for the
paired provider, which uses everything from its source. `query` was constructed
with `QueryExecutionSettings.source_transactions` using the same transaction
limits.

On first use, the query records the initialization identity in its own storage
before the provider touches the database. The provider then creates or binds the
source journal and streams a consistent read of the existing rows, and the query
commits the completed handover with the source watermark. On reopen the
provider verifies that handover and the query's progress. The source admits no
SQL writes until the handover is committed, so no change can fall between the
snapshot and the journal; the lesson also waits for query readiness before its
first write. The application then applies file changes through the source's SQL
endpoint. This is source-specific bootstrap code supplied by the SQLite
plugins, not an application-owned snapshot race.

**Try it.** Run `cargo test --locked --features persistence held_alert_recovers`.
It closes and reconstructs the same SQLite source, query, journal, and alert reaction,
including a reopen that submits no new input.

#### Establish the handover before consuming rows

Every provider implements `SubscriberBootstrapProvider`, however it is
connected. A provider node calls it for each session; a query calls an attached
provider directly. The provider and the subscribing query cooperate in this order:

1. Prepare the source subscription and determine whether saved query state is
   reusable, needs a volatile refresh, or requires an explicit reset.
2. Establish whether this start has a real snapshot or only checkpoint-based
   replay.
3. Stream the snapshot while preserving the live-input boundary.
4. Complete any boundaries known only after the snapshot closes.
5. Commit the source watermarks, completed-bootstrap marker, and final
   initialization state together.

```mermaid
sequenceDiagram
    participant P as Bootstrap provider
    participant S as Source system
    participant Q as Query owner
    Q->>P: prepare / prepare_with_state
    P->>S: Establish subscription and snapshot boundary
    Q->>P: snapshot / snapshot_with_state
    P-->>Q: Snapshot changes and source watermarks
    Q->>P: complete_snapshot
    P-->>Q: Final watermarks and completion state
    Q->>Q: Commit completed handover
    S-->>Q: Live changes after covered progress
```

Ready, RefreshVolatile, and ResetRequired are different outcomes. Report a
database failure as a failure; an empty snapshot means the source was empty at
its boundary. `has_pending_snapshot` distinguishes a fresh initial load from a
replay-only start, which preserves completed initialization. Behind a provider
node, a session proceeds only from `Ready`: for a volatile query the node
retries a `RefreshVolatile` preparation once with empty state, and any other
outcome fails the session.

| Saved state at start | Initialization decision |
|---|---|
| No prior initialization | Establish a real snapshot/live cut and commit its covered watermarks |
| Completed reusable persistent state | Replay after the saved cursor; do not reload a fresh snapshot as though it were history |
| Completed volatile input view | Refresh current input, including deletions while stopped; the volatile refresh policy can apply under Strict |
| Interrupted persistent initialization | Remains incomplete; Strict does not declare it complete or silently erase it |
| Typed replay gap | Strict fails; AutoReset needs permission and a bootstrap provider, attached or over edges, and refuses a persistent reset with bound durable destinations |
| A durable producer's output began another incarnation | The subscriber fails: a durable output begins another incarnation only when it is recreated or reset, and that change plans its subscribers' rebuild too ([Chapter 18](#change-a-components-configuration)) |
| A volatile producer's output began a higher incarnation | A new numbering: the subscriber follows it from its first change |

Live pipes are already bound while the snapshot is captured. Buffered changes
covered by the boundary are skipped; later changes remain input work.
Completing bootstrap makes the query readable/ready but can leave replay to
process, as the [readiness table](#read-a-readiness-observation) explains.

#### Make watermarks describe real coverage

`BootstrapSnapshot` carries a stream of changes and
`BootstrapWatermark` values. Each watermark names the stream, optional source ID,
framework sequence, and optional opaque source position covered by the snapshot.
A watermark from a query's output snapshot names the upstream output's producer
identity instead of a source ID and position.

Those values must describe the same source boundary. A sequence number invented
from the number of rows in a dump is not necessarily a valid change-stream
position. Sequence zero is valid only when it is the true boundary, not a
default for "position unavailable." A relaying source's handover function
follows the same rule: the boundary it reports must be positions that the
provider's snapshot includes.

A completed query-wide bootstrap marker is not a checkpoint for every source.
One source can still need initialization when another already has valid saved
progress. Replay through intermediate components needs the progress of the
component that processes the input, not a match inferred from component names.

Connect live input through bounded paths during initialization. A provider
that buffers changes outside the graph must bound and own that buffer too.
Timeouts and capacity pressure are errors or explicit backpressure decisions,
not reasons to drop the oldest unseen changes.

#### Persist external initialization intent

Some sources must create external state, such as a replication subscription.
`prepare_with_state` and `snapshot_with_state` receive a borrowed
`BootstrapState` service in the query's own storage domain.

Write initialization intent **before** the external action. On restart, read
it to identify and verify the same subscription rather than creating another.
Return final handover bytes from `completion_state`; the query commits them
with the watermarks and completed marker.

For Stockroom, the bytes might identify a database subscription and its
snapshot boundary. Validate the recovered identity against the configured
database before reusing it. The state is small, [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits)
initialization metadata, not an unrestricted application store.

Initialization metadata survives an explicit query reset so the provider can
reuse or release external state coherently. Deprovision removes it.
The borrowed service cannot escape its callback or become an independent writer.

Behind a provider node, these calls receive a session state holding what the
query saved for that producer. Each write returns to a persistent query as a
state marker. The query stores markers that arrive before its first snapshot
record at once, and each provider's final state when the bootstrap completes.
State that outlives a session, such as a replication slot, belongs to the
paired source, which removes it when the source is erased; name it from the
source's identity, never from provider configuration.

#### Bind replay to the query's progress owner

`QuerySourceProgress` publishes committed input progress. A source or bootstrap
provider using `SourceProgressReader` must return the supplied reader from
its recovery hook. Bind the query's own `QuerySourceProgressResource`, not
another owner with matching names, so both participants observe the same
transaction owner. At start, the query rejects a provider whose recovery reader
belongs to a different owner.

A read-only progress capability does not itself retain source history.
The source must separately guarantee that input after that progress remains
available for replay. State the retained-until-subscriber boundary explicitly.

#### Finish snapshot cleanup

Dropping the snapshot stream must cancel its work. A provider with auxiliary
workers must implement `stop` and await them before query storage is released.
Retain incomplete cleanup after timeout or cancellation, and reject a second
snapshot owner until cleanup succeeds.

A provider node stops each session's provider when the session ends. Requests
that arrive before the node starts wait for it; stopping the node fails the
sessions in progress, and a disposed node rejects requests.

A successfully stopped paired provider can be replaced even if its old handle
is retained. That handle must not resume or cancel the replacement. Conversely,
dropping an active or failed-cleanup handle is not evidence that its workers
finished. A rejected replacement must leave a valid stopped original usable.

Verified retirement needs a stronger held lifecycle than a sampled successful
stop. For a provider bound to a query as a resource, `freeze_for_retirement`
prevents reuse while a configuration removal is being resolved;
[Chapter 18](#retire-a-managed-durable-path-without-discarding-work)
shows how management holds that exclusion.

This completes the single-owner Stockroom bootstrap path. Snapshot rows are not
automatically one upstream database transaction; preserve that distinction from
the complete source groups in [Chapter 14](#14-preserve-transactions).

#### Subscribe several queries to one source

**Alternative: multiple subscribers.** One inventory source can feed both
`low-stock` and a second audit query. Do not create a source per query or make
both queries publish through one progress owner. Give each query its own
`QuerySourceProgress` and bind it to that query; matching names or a separately
allocated same-named owner are not equivalent bindings. The source's port view
confirms the oldest position its running queries saved, so a stopped query does
not hold the source's history.

Independent snapshots can cover different source positions. A source-defined
`InputPositionPolicy` compares those physical positions. The graph gives the
policy to each query when its edge binds, and each query filters replayed input
against its own checkpoint, so a re-read or catch-up never delivers a change to
it twice. Do not take the minimum of unrelated query counters or fabricate a
combined checkpoint. Logical output positions and original/immediate transport
counters remain separate from that comparison.

Each query subscribes, restarts and catches up on its own, as
[Subscribe, restart and catch up](#subscribe-restart-and-catch-up) describes.
Do not reopen one query's recovery state as another query's state.
See the [PostgreSQL](../../../components/sources/postgres/DESIGN.md#cursors-and-feedback),
[MySQL](../../../components/sources/mysql/DESIGN.md#cursors-and-binding) and
[SQLite](../../../components/sources/sqlite/DESIGN.md#ordering-checkpoints-and-recovery)
contracts for each source's retention and recovery rules.

#### Pair separately loaded SQLite components

**Host profile: separately loaded source and bootstrap libraries.** A loaded
SQLite source and its paired provider share one engine: the provider reads
through the source's own worker coordination and journal, not another
connection found by database path. Configure the journal source,
`drasi.source/sqlite-replay-transactions`, with `coordinatedSnapshot: true`, and
connect one `drasi.bootstrap-provider/sqlite-coordinated` provider node to its
`bootstrap` input. When a provider is connected, the source creates its
library's coordinator from its own progress owner; there is no coordinator
resource to declare. Chapter 17 lists the complete bindings in
[source-owned database initialization](#declare-source-owned-database-initialization).

The unpaired `drasi.bootstrap-provider/sqlite-snapshot` reads the file directly. It reports
no watermark, so writers must stay quiet until the queries finish loading, and
it cannot replace coordinated persistent initialization. Neither provider
exposes SQL reads or writes through DrasiLib; the source's REST API, or its
`SqliteHandle` when the source crate is linked, remains the application
interface.

#### Combine initial data from multiple inputs

**Alternative: multiple initial datasets.** A query joining database inventory
with an HTTP catalog needs both initial datasets. Give each source its own
provider node and connect each source's `snapshot` output to the query's
`bootstrap` input, beside the data edges. The query reads the sessions in turn
and commits all of their boundaries and completion states with its
completed-bootstrap marker; a partial load remains incomplete.

This combines initialization protocols, not their guarantees. The HTTP snapshot
has no cut, so the application must keep catalog changes quiet until the query
has loaded, and the sources share no single snapshot instant. The
[PostgreSQL/HTTP example](https://github.com/drasi-project/drasi-server/tree/29ff787a28717bc760df9840d1f2264026a75263/examples/postgres)
wires one provider node per source with bootstrap edges from every input
source; the [Host profile](#declare-shared-progress-and-composed-bootstrap-resources)
in Chapter 17 shows the same edges.

A query can combine provider objects instead: build a
`CompositeBootstrapProvider::new(instance, graph, query, providers)` and attach
it as the query's `bootstrap` resource. The composite:

- takes distinct provider objects with distinct resource IDs, up to a
  [limit](../../../docs/reference/plugin-interface.md#service-and-provider-limits); children that read query progress must share the query's
  one progress owner;
- streams the children in order without collecting their snapshots;
- stores each child's initialization state under its resource ID in one
  versioned record, so keep the order and membership stable;
- commits the combined completion state and watermarks in the query's
  transaction;
- reports the strongest preparation outcome (`ResetRequired`, then
  `RefreshVolatile`, then `Ready`); after any other outcome than `Ready`, it
  stops and rearms every child, including those that returned `Ready`, before
  preparation retries;
- awaits cleanup of every child after cancellation or failure.

Strict incomplete persistent initialization still requires an explicit recovery
policy; composition does not authorize erasing it.

**Summary.** Bootstrap is a handover protocol, not just an initial load.
Providers are components connected by bootstrap edges or objects attached to
one query; either way, each subscriber drives its own session and commits the
boundary its snapshot covers. Prepare subscriptions before consuming rows,
report truthful watermarks, retain external initialization identity, and await
cleanup. The query then starts from a recoverable boundary.

### 12. Retain input and replay output

Protect the intervals before a query accepts inventory and after it commits an
alert. The goal is not merely to have data somewhere on disk, but to know
which owner remains responsible for each unfinished handoff. At the end of
this chapter you will know how Stockroom retains its input and replays its
query's output after a restart.

Stockroom's running persistent path retains input in the SQLite source
and output in a QoS journal. This chapter explains its outgoing connection,
then shows two alternatives: admission for externally submitted input and a
snapshot input for a materialized view.

#### Distinguish input, output, and replay positions

Suppose query output 7 contains operations 0 and 1 for two different products.
A retry may arrive at transport position 12 while still representing output 7.
It is the same business work arriving again, not a new order. Store the identity
returned by the relevant API instead of deducing it from an unrelated counter.

| Value | Identifies | Use |
|---|---|---|
| `ElementReference` / `RecordId` | A particular node, relationship or result row | Update the same data item |
| `ChangeSetId` and operation ordinal | A batch and an operation within it | Distinguish operations, including equal-valued records |
| Output stream and logical sequence | Emissions from one output | Order new output; one emission can contain several operations |
| Output incarnation | One numbering of an output: the time, in microseconds since the Unix epoch, at which the graph began it | Order across numberings: a producer's changes are ordered by incarnation, then sequence |
| Transport sequence | A particular delivery/re-emission stream position | Track transport, not deduplicate business effects |
| Source position | An upstream resume location, such as a database log position | Resume source history using that source's comparison rules |
| Component generation | One constructed object in the graph | Reject handles belonging to a replaced object |
| Graph/configuration revision | Accepted topology or saved-definition version | Reject stale configuration changes |

These are not interchangeable counters. A component's UUID is its stable
identity, not its processed-input position. Its editable name is neither.
Framework metadata belongs in `SystemMetadata`, business attributes in records.
Derive new envelopes rather than mutating shared input, preserving the attribution
and lineage required by the transformation.

| Event | What the subscriber should do |
|---|---|
| Normal processing | Apply the next logical output in the current incarnation |
| Replay of committed output | Recognize the original logical output even if its transport sequence changes |
| Stop/start of the same query object | Keep the same incarnation; a reset of the query's state begins a new one |
| Persistent query reopen | Validate the same scope, configuration, stores and incarnation before continuing |
| New volatile query object | Treat its output as a new numbering, with a higher incarnation; old cursors cannot identify it |
| Component replacement | Acquire fresh component handles; a durable output keeps its stored incarnation |
| Explicit query reset | Use an authorized rebuild/snapshot policy, not the old cursor |

The graph assigns each component object's outputs their incarnation when the
object first starts, and a durable output keeps the one stored with its data.
A volatile query's output begins a new incarnation with each object, because
its data disappears with that object. A fully persistent query instead
recovers its checkpoints, outbox and live results from storage, under the
incarnation stored with them. A reset of its state begins a new numbering at a
new incarnation. Equal projected values do not promise equal row IDs across
every reset.
These query examples use the query plugin's indexed implementation. A plugin
profile that explicitly discards its evaluator on stop has a different restart
contract; consult that profile before reusing a cursor.

#### Register a bounded codec

Persistent transport needs executable validators, not only schema names.
`EnvelopeCodec` is the bounded JSON envelope codec; `BinaryEnvelopeCodec` is the
binary alternative. Record payload encoding remains schema-specific.

<!-- illustration: envelope-codec -->
```rust
fn codec() -> anyhow::Result<EnvelopeCodec> {
    let mut codec = EnvelopeCodec::new(
        NonZeroUsize::new(1024 * 1024).expect("positive size"),
    );
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(codec)
}
```

Register every schema the path carries with a trusted executable
validator. Decoding validates both that schema and the outer encoding.

#### Protect query output handoff

This is the path the SQLite-backed Stockroom uses. Open its output journal with
replay receipts:

<!-- excerpt: stockroom/src/persistence.rs#output-journal -->
```rust
let journal = QosChannel::persistent_with_recovery(
    QosChannelDefinition {
        stream: StreamId::try_new("low-stock/out")?,
        capacity: size(128),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    },
    provider.create_indexes(GRAPH, &component_id(767)).await?,
    codec()?,
    "low-stock",
    QosRecoveryOptions::Replay(ReplayOptions {
        receipt_capacity: size(128),
    }),
)
.await?;
```

A QoS channel appends once and keeps a cursor for each named subscriber. Its
lossless retention policy backpressures new work while required subscribers are
behind. Give the graph this resource and use it on the edge:

<!-- illustration: journal-binding -->
```rust
let output_journal = ResourceId::try_new("output-journal")?;
let handle = journal.resource();
batch = batch
    .declare_resource(ResourceSpecification {
        id: output_journal.clone(),
        purpose: handle.purpose(),
        ownership: ResourceOwnership::Graph,
        binding: "output-journal".into(),
    })?
    .provide_resource(output_journal.clone(), handle)?
    .connect(
        EdgeDefinition::new(
            endpoint(component_id(757), "out")?,
            endpoint(component_id(759), "in")?,
        ),
        Box::new(journal.definition().pipe(output_journal, "alerts", SubscriptionStart::Earliest)),
    );
```

This **replaces** the bounded edge from the first application. Opening a
persistent channel does not make some other edge durable. The tracked query
retains committed output until every required destination accepts it. If the
process stops after journal acceptance but before confirmation, replay receipts
recognize the same logical output despite a new transport sequence.

Tracked destination membership includes component, port, subscriber and journal
identity. Keep those identities and delivery tracking enabled while output is
pending. An allowed replacement under the same destination identity inherits its
unfinished work.

Earliest, Latest and After select a **new** subscriber's starting position;
rebinding, restarting or replacing an existing subscriber preserves its saved
cursor. Removing the subscriber's edge, or the subscribing component,
unsubscribes it and retires the cursor; subscribing the same name again starts
afresh from the new edge's start. Only unsubscribing or
explicit retirement releases its obligation.

#### Acknowledge only the promised boundary

`EnqueueReceipt` proves acceptance, not handling. On failure, distinguish
NotAccepted from Unknown; cancellation can leave acceptance unknown too.
`send_batch` is not atomic: a failure can retain receipts for an accepted prefix
and envelopes that were never attempted.

A received `Delivery` may carry an `Acknowledgement`. Complete it with the
real handling outcome; dropping it does not acknowledge work. Acknowledged
subscribers have one outstanding delivery each, regardless of journal capacity.
The reaction in Chapter 13 commits its promised work before completing the batch.

#### Bound retained history and caches

Retained stores and non-shared QoS journals also support byte quotas. A journal
charges an envelope once, not per subscriber; lossless retention reclaims only
safely handled history. A smaller quota on reopen preserves existing obligations
and blocks new admission until safe pruning is possible.

`OutboxPageLimits` through `IndexedJournalOptions` or `QosJournalOptions` bounds
the decoded payload cache. Page bytes measure stored records; admission quotas
measure binary envelopes. Startup still validates complete history. The
shared-storage alternative in Chapter 14 has bounded history pages but
count-based admission reservations. Set limits on the resource owner
and preserve them in its reconstruction recipe; see
[journal resource limits](../../../docs/reference/pipe-qos.md#optional-journal-resource-limits).

**Try it.** Run with `--hold-alerts`, lower a quantity, and wait for the retained
alert message. Stop and reopen without that option. Compare the pending count
at open with the count on one more idle reopen. This separates stored output
from completed handling without relying on a timeout.

<a id="assemble-a-retained-path"></a>

#### Alternative: durable source admission

For an ingress protocol without its own durable change log, use graph-owned
admission instead of inventing another source WAL:

```mermaid
flowchart LR
    Client["Inventory client"] --> Admission["SourceAdmission"]
    Admission --> Input["Persistent input QoS journal"]
    Input --> Query["Query state and outbox"]
    Query --> Output["Persistent output QoS journal"]
    Output --> Alerts["Recoverable alert reaction"]
```

This replaces the input protocol, not the running lesson's SQLite journal.
Reuse the codec above and define a lossless input channel. Admission never
drops an accepted write, so it refuses a channel with lossy
`RetentionPolicy::PruneOldest` retention; when the channel is full, a
submission is refused until a subscriber catches up:

<!-- illustration: channel-definition -->
```rust
fn channel_definition(stream: &str) -> anyhow::Result<QosChannelDefinition> {
    Ok(QosChannelDefinition {
        stream: StreamId::try_new(stream)?,
        capacity: NonZeroUsize::new(32).expect("positive capacity"),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    })
}
```

A `RetainedPipe` is useful for a lower-level single-subscriber retained
connection. Give independent subscribers independent cursors, or use a QoS
channel.

<a id="protect-source-admission"></a>

Open the input channel with producer admission:

<!-- illustration: source-admission -->
```rust
let incoming = QosChannel::persistent_with_recovery(
    channel_definition("inventory/out")?,
    provider.create_indexes(GRAPH, &component_id(768)).await?,
    codec()?,
    "inventory",
    QosRecoveryOptions::Admission(AdmissionOptions {
        construction_scope: INSTANCE.into(),
        graph_id: GRAPH.into(),
        component_id: component_id(758),
        max_producers: NonZeroUsize::new(1).expect("positive capacity"),
        receipts_per_producer: NonZeroUsize::new(32).expect("positive capacity"),
    }),
)
.await?;
let admission = SourceAdmission::new(
    incoming.clone(),
    PortId::try_new("out")?,
)
.await?;
```

The instance scope must match the application's stable identity.
The persistent companion uses its own constant for that scope.
Declare/provide this input resource and select its subscriber pipe exactly as for
the output journal above. Admission receipts identify client submissions;
replay receipts identify the immediate persistent producer's output. A channel
has one recovery mode, `Admission`, `Replay` or `Disabled` (the default), and
must be reopened with the same mode.

A source exposing this service returns it from `Source::admission`.
The graph services its bounded mailbox; it does not also call `next` to publish
the same data. All source outputs must use the configured QoS channel.
Scope, schema, identity, and sequence validation precede its single admission
commit.

Its recovery hook describes the **channel it is bound to**, not an intended
guarantee:

<!-- illustration: admission-contract -->
```rust
fn recovery_contract(&self) -> ComponentRecovery {
    ComponentRecovery::admitted(self.admission.channel().durability())
        .replay_to_durable_delivery()
}
```

This is an alternative admission-backed source, not the SQLite source used by
`--state`. The HTTP source supports binding that same service through
its `admission` resource; its durable routes use sessions and receipts rather
than the volatile events route from Chapter 5.

Register a producer, then submit consecutive client sequences:

<!-- illustration: admission-retry -->
```rust
admission.wait_active().await?;
let producer = admission
    .register_producer(component_id(769))
    .await?;
let first = admission.admit(&producer, 1, &input).await?;
let retry = admission.admit(&producer, 1, &input).await?;
ensure!(first == retry, "identical retry must return the original receipt");
```

Here `input` is the same encoded inventory envelope in both calls. The receipt
proves storage-backed acceptance that survives a process restart, not query
completion or a business effect.

`admit` never waits. When the admission mailbox is full, or a subscriber is
committing its progress, it returns `Busy`; retry with the same session,
sequence and unchanged input. To wait for capacity instead, call `admit_wait`
and bound it with your own deadline:

<!-- illustration: admission-wait -->
```rust
let receipt = tokio::time::timeout(
    Duration::from_secs(5),
    admission.admit_wait(&producer, 2, &next),
)
.await
.context("the inventory journal stayed full")??;
```

`admit_wait` is woken by the admission service rather than polling, and follows
the same session, sequence and receipt rules as `admit`. It never carries a
request into a restarted activation. If the deadline cancels it before the write
starts, the input and its sequence remain unused. Once the write has started, a
lost response is uncertain in the same way as with `admit`: resolve it as
described below instead of resubmitting automatically.
`admit` and `admit_wait` take a `ChangeEnvelope`. When the input carries trace
context, wrap both in an `EnvelopeMessage` and call `admit_message` or
`admit_message_wait`; the context travels with the input but is never stored.
Wait for the admission service's own `wait_active` boundary after activating
the graph. Component startup alone does not establish that its admission mailbox
is ready. Before activation and while stopped, durable admission rejects sends;
it does not behave like a volatile application channel that buffers while stopped.

A graph can feed its own results back into a source, for example when a reaction's
`handle` admits a follow-up change. Opt in with
`DrasiLibBuilder::with_feedback_shutdown(true)` and admit from the callback
through `SourceAdmission::feedback`. Shutdown then closes external admission
first and drains the finite feedback before it stops the graph; feedback that
never ends fails within the cleanup budget instead of being acknowledged.
Spawned workers and external callers keep using ordinary admission.

Retain the producer session, client sequence, and original content when a
response is lost. Resolve uncertainty with `producer_status`,
`admission_receipt`, or the identical retry. Changed or expired retries must
not become new input. Starting a new session to avoid an uncertain result can
duplicate business work.

Receipt history and producer counts are bounded. Plan capacity for the retry
window the client needs. State that finite retry window in the client contract
and retire producers explicitly when their obligations permit it.

#### Alternative: bring a durable view up to date

Reading a snapshot and then subscribing leaves a gap in which changes can
be missed. Applying both a snapshot and overlapping output can apply the same
change twice. A correct handover must coordinate the live connection, snapshot
boundary, retained history, and subscriber progress.

```mermaid
sequenceDiagram
    participant C as Reaction
    participant Q as Query output owner
    C->>Q: Establish live input before fetching recovery state
    Q-->>C: Keyed snapshot through S and retained output
    C->>C: Replace the view and complete its recovery boundary
    Q-->>C: Buffered and live output
    C->>C: Discard covered output; handle later sequences in order
```

For an application reaction, DrasiLib supplies this machinery through a
snapshot input: at every start the reaction receives each input's current
contents, then only the changes that content does not already cover. Query
results reach an application only through its reactions.

A snapshot envelope means **replace the view**. A progress-only envelope
means a recovery decision without business rows; it is not permission to
silently skip work. Stockroom's simple live-only view cannot apply either:
`apply` fails, and the `Alerts` reaction reports a permanent delivery failure that
stops it rather than pretending to implement recovery. Add a recovery-aware
owner before accepting them.

#### Recover a keyed view at every start

An application reaction that keeps a view of a query declares a **snapshot
input**: wrap its constructor in `drasi_lib::application::snapshot_input` and
declare the reaction (`kind: drasi.reaction/application`) with the query as its input. At
every start DrasiLib reads the query's current contents, as it does for a
plugin reaction that declares snapshot inputs
([Chapter 21](#keep-current-results-from-a-starting-state)), and delivers them first: one envelope per input stream, on
the reaction's `bootstrap` port, holding the input's whole contents. The
reaction replaces what it holds for that input with it. It then receives only
the changes that content does not already cover.

```text
query -> application reaction (snapshot input) -> view
```

The view needs no checkpoint of its own: after a restart, the starting state
replaces it. Persist the view only when it must survive without its inputs;
replacement then clears and rewrites its partition, and an interruption retries
the replacement. A view that cannot take a replacement does not declare a
snapshot input, and receives only changes.

This restores materialized views; irreversible actions still need their
destination-specific protocol.

**Summary.** Durable handoff requires retained responsibility, stable identity,
and truthful receipts at every boundary. Input admission, query output replay,
and reaction recovery solve different failure windows. Stockroom can now retain
an alert; the next chapter makes "handled" mean something durable.

### 13. Complete business work

An alert is not finished merely because it left a queue. Stockroom may update
application state or request replenishment from another system. Those two
destinations need different completion contracts. At the end of this chapter
Stockroom will save each reorder and its completion in one transaction, and
you will know what a remote effect needs as well.

#### Resume at the first unfinished operation

`DeliveryRunner` records the exact input identity/content before destination work
and advances only the completed operation prefix. If operation two fails, it
does not acknowledge past that failure. Keep the upstream envelope until the
whole batch finishes.

Operation keys combine stable delivery scope and logical producer identity, not
retry transport sequence or replacement configuration. A last-seen message
number written before handling is not equivalent. After interrupted handling,
stop and clean up the runner before reuse; await `shutdown` before releasing its
storage.

#### Construct the running reaction

Stockroom's `--state` mode uses a transactional reorder reaction. Its complete
runner construction is:

<!-- excerpt: stockroom/src/persistence.rs#delivery-runner -->
```rust
let indexes = provider.create_indexes(GRAPH, &component_id(759)).await?;
let contract = ComponentRecovery::transactional_delivery_reaction(&indexes)?;
let runner = Arc::new(Mutex::new(DeliveryRunner::new_transactional(
    DeliveryScope::new(INSTANCE.into(), GRAPH.into(), component_id(759))?,
    indexes,
    codec()?,
    DeliveryOptions {
        scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
        max_streams: size(1),
        receipts_per_stream: size(128),
    },
)?));
```

The store is the RocksDB state store from Chapter 10. `codec` registers
the standard graph-change schema and a message-size limit. `DeliveryScope` names
the stable instance, graph, and reaction. The module's `size` helper constructs
positive `NonZeroUsize` bounds. The runner makes one attempt per delivery; when
a delivery fails transiently, the graph retries the same input in place
([Handle delivery failures](#handle-delivery-failures)).

The reaction owns this runner, returns `contract` from `recovery_contract`, and
awaits `deliver_transactional` in `handle`. Its claims provide `persistence`
and require `exactlyOnceDelivery` at its input, because the runner keys each
delivery on the producer's identity and position:

<!-- excerpt: stockroom/src/persistence.rs#durable-description -->
```rust
fn claims(&self) -> InstanceClaims {
    // Saved reorders survive a restart, and the runner's ledger keys each
    // delivery on the producer's identity, so the input needs a producer
    // whose identity and replay position also survive a restart.
    InstanceDeclaration::undeclared()
        .providing(Claim::component(Capability::Persistence))
        .requiring_on_inputs(&self.descriptor, Capability::ExactlyOnceDelivery)
        .claims()
}
```

The persistent query's output identity is durable and replays from its
committed position, so the edge passes the graph's check
([Chapter 5](#declare-what-a-component-guarantees)). Its lifecycle hooks show
what a component with saved state does at each boundary:

<!-- excerpt: stockroom/src/persistence.rs#durable-lifecycle -->
```rust
async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
    saved_reorders(&mut *self.runner.lock().await).await?;
    Ok(())
}

async fn pause(&mut self, _context: &PauseContext) -> anyhow::Result<()> {
    Ok(())
}

async fn resume(&mut self, _context: &ResumeContext) -> anyhow::Result<()> {
    Ok(())
}

async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
    Ok(())
}

async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
    let mut runner = self.runner.lock().await;
    if context.erases_owned_state() {
        runner.erase().await?;
    }
    runner.shutdown().await
}
```

`start` reads the saved reorder view, so a damaged store fails activation
instead of failing on a later alert. `pause`, `resume` and `stop` have nothing
to do, because the graph drives `handle`. `dispose` closes the runner. A healthy
stop and start therefore keep the same transaction owner; closing it in `stop`
would leave the same initialized reaction unusable after a restart. Removing
the reaction erases its saved reorders: `dispose` then receives
`StateIntent::Erase`, and `erases_owned_state` makes it erase the runner's store
before closing it. A failed erase is retried, so the erase must be safe to
repeat. Run
`cargo test --locked --features persistence durable_reaction_stop_start`
to exercise this distinction.

`SaveReorder` updates a versioned, keyed reorder view and advances a handled
counter through the borrowed `TransactionContext`. The view and the operation's
completion share one storage transaction.

`DeliveryRunner::read_state` reads a named committed value through that same
owner and transaction gate. Stockroom uses it to print `Saved reorders` at
startup and after every completed batch. This is a read of business state,
not a projection of whichever rows the query currently matches.

**Try it.** Create a low-stock product, verify it appears in `Saved reorders`,
then restart without editing the file. Restock it and verify that the saved
view becomes `[]`. Repeat with `--hold-alerts`: the saved view stays empty until
the retained alert is handled.

Stored view versions and handled positions are validated. Per-record state
without a matching enumeration index continues to process and recover, while
the display reports that the full view is unavailable. It is never presented
as an empty saved view. Listing every reorder in such a store needs a matching
enumeration index; use fresh directories for these exercises and preserve
existing data.

#### Commit local business state with completion

For state entirely within one transaction owner, use
`DeliveryRunner::new_transactional` and `deliver_transactional`.
A `TransactionalDeliveryHandler` receives a borrowed `TransactionContext`.
Its business writes and one operation's completion commit together.

Stockroom derives each record key from both parts of its `RecordId`, not from
quantity, SKU display text or transport sequence:

<!-- excerpt: stockroom/src/persistence.rs#reorder-key -->
```rust
fn reorder_key(id: &RecordId) -> String {
    let bytes = id
        .value()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("reorder/{}/{bytes}", id.namespace())
}
```

The per-record entry stores quantity. For this small example, a second `reorders`
entry enumerates the view as `SavedReorders { version, handled, rows }`, whose rows
contain `SavedReorder { sku, quantity }`. `decode_reorders` validates version 1
and checks that its handled count agrees with the separately stored counter.
Only a new, zero-handled store is interpreted as an empty view; an older store
without a matching enumeration entry returns unavailable, not empty.

Here is the complete operation handler. Every read and write uses the runner's
borrowed transaction, including the enumeration index:

<!-- excerpt: stockroom/src/persistence.rs#save-reorder -->
```rust
#[async_trait]
impl TransactionalDeliveryHandler for SaveReorder {
    async fn handle(
        &self,
        item: DeliveryItem<'_>,
        state: &TransactionContext<'_>,
    ) -> anyhow::Result<()> {
        let mut reorders =
            decode_reorders(state.get("reorders").await?, state.get("handled").await?)?;
        match item.operation {
            ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                let row = QueryChangeCodec::decode_row(after)?;
                let quantity = row
                    .values
                    .get("quantity")
                    .and_then(|value| value.as_i64())
                    .context("reorder requires integer quantity")?;
                let sku = row
                    .values
                    .get("sku")
                    .and_then(|value| value.as_str())
                    .context("reorder requires sku")?
                    .to_owned();
                let key = reorder_key(after.identity());
                state.put(&key, ElementValue::Integer(quantity)).await?;
                if let Some(reorders) = &mut reorders {
                    reorders.insert(key, SavedReorder { sku, quantity });
                }
            }
            ChangeOperation::Deleted { identity, .. } => {
                let key = reorder_key(identity.identity());
                state.remove(&key).await?;
                if let Some(reorders) = &mut reorders {
                    reorders.remove(&key);
                }
            }
        }
        let count = match state.get("handled").await? {
            None => 0,
            Some(ElementValue::Integer(value)) => value,
            value => anyhow::bail!("invalid handled counter: {value:?}"),
        };
        let handled = count.checked_add(1).context("handled counter exhausted")?;
        if let Some(rows) = reorders {
            state
                .put(
                    "reorders",
                    ElementValue::String(
                        serde_json::to_string(&SavedReorders {
                            version: 1,
                            handled,
                            rows,
                        })?
                        .into(),
                    ),
                )
                .await?;
        }
        state.put("handled", ElementValue::Integer(handled)).await?;
        Ok(())
    }
}
```

For an update to quantity 2, the record entry and enumeration row become 2,
the handled counter advances, and the runner commits those writes with this
operation's completion. A failure before commit leaves all of them uncommitted.
On deletion, both the record entry and its enumeration row disappear in that
same boundary. A crash after commit cannot leave the index behind the mutation.
For larger views, use an appropriately indexed transactional representation
rather than rewriting a serialized map per operation.

The reaction calls the runner before publishing successful batch completion:

<!-- excerpt: stockroom/src/persistence.rs#durable-handle -->
```rust
if runner.recovery_required() {
    // An earlier commit's outcome is unknown. Only a runner reopened
    // from storage can tell, so stop instead of retrying here.
    return Err(LifecycleError::terminal(anyhow::anyhow!(
        "a reorder commit's outcome is unknown; restart Stockroom to resume from storage"
    ))
    .into());
}
runner.deliver_transactional(&input, &SaveReorder).await?;
let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
println!("Saved reorder changes through query sequence {sequence}.");
self.completed.send_replace(sequence);
```

The first check handles an uncertain commit. If an earlier commit's outcome is
unknown, only a runner reopened from storage can tell whether it happened, and
retrying here could save the reorder twice. `handle` therefore returns a
terminal `LifecycleError`, which fails the reaction instead of entering the graph's
delivery retry. Restarting Stockroom reopens the runner from storage and
resumes at the first unfinished operation.

The context supports named `get`/`put`/`remove` state and graph-element
operations. Keep all commit-sensitive state and writes in this borrowed
context for the duration of the callback. The owning transaction supplies the
commit boundary.

External calls cannot join this transaction. A handler that both saves a local
quantity and sends an email still needs a separate external-effect protocol.
Similarly, per-operation atomicity does not mean that every observer sees a
whole source transaction's effects simultaneously.

The runner persists its handling mode. Reopening external completion state as
transactional state, or the reverse, is not a supported reinterpretation.
Retry after confirmed rollback is different from retry after an uncertain
commit; uncertainty fences the owner until cleanup and recovery resolve it.

<a id="complete-an-external-action"></a>

#### Alternative: complete an external action

For an external destination, use `DeliveryRunner::new` with a `DeliveryHandler`,
not the local transaction handler. Define the destination contract explicitly:

<!-- illustration: external-handler -->
```rust
#[async_trait]
trait ConfirmedOrders: Send + Sync {
    async fn complete(
        &self,
        operation_id: &str,
        operation: &ChangeOperation,
    ) -> anyhow::Result<()>;
}

struct ReorderHandler(Arc<dyn ConfirmedOrders>);

#[async_trait]
impl DeliveryHandler for ReorderHandler {
    async fn handle(&mut self, item: DeliveryItem<'_>) -> anyhow::Result<()> {
        self.0.complete(&item.id.to_string(), item.operation).await
    }
}
```

`ConfirmedOrders` is supplied by the application. It must perform or verify the
action and use the stable operation ID for deduplication. Returning after an
untracked enqueue violates the contract; HTTP 202 normally proves queue acceptance,
not completed replenishment.

A remote action can succeed just before its acknowledgement is lost. The local
ledger cannot atomically commit that action. The destination must support
idempotency or confirmation lookup keyed by the same operation identity.
Transport success alone does not provide duplicate-effect protection.

Choose the failure scope and the stream and receipt bounds explicitly. The
runner makes one attempt per delivery and does not retry by itself. Tell the
graph what kind of failure occurred: wrap a destination outage in
`DeliveryFailure::transient`, or `transient_after` for a `Retry-After`, and the
graph retries the same input in place; wrap a rejection that retrying cannot
fix in `DeliveryFailure::permanent`
([Handle delivery failures](#handle-delivery-failures)). Repetition does not
repair invalid data or an unknown commit outcome.

For whole-envelope transport, `DeliveryBatch` and `DeliveryBatchIdentity` avoid
serializing the full envelope per operation. Before effects, the receiver derives
identity from decoded content and its configured delivery scope and compares
it with the request. A supplied digest is not proof. Network admission and
shutdown still need bounded ownership.

#### Expose an honest component contract

The reaction reports Handled only after its runner completes the batch.
`ComponentRecovery::transactional_delivery_reaction(&indexes)` describes the
transactional state and completion that this runner provides. A reaction using an
unrelated state store cannot acquire that guarantee by returning the same enum
value.

For external work, retain destination-specific confirmation evidence rather
than advertising a stronger recovery contract than the destination provides.
Recovery assertions verify declared and bound capabilities; they cannot prove
an opaque external system's behavior.

<a id="track-handled-input-without-claiming-persistence"></a>

#### Alternative: track handled input without persistence

A standalone continuous model or `Handled` reaction can record the input it has
handled without becoming a query. Bind
its own `QuerySourceProgress` using
`ComponentRecovery::with_volatile_input_progress`; Host factories expose
the equivalent optional `input_progress` Checkpoint dependency.

The graph publishes that owner's progress only after successful handling,
all output acceptances, continuations and completion callbacks. It also handles
batching and replay filtering. A failed or cancelled operation cannot publish
a handled prefix as if the whole operation succeeded. The plugin must not
advance the owner itself; the Host-only `input_progress` handle never crosses
the interface.

This is **volatile** progress. A clean stop/start of the same instance retains
its handled prefix, but replacement or process failure is not persistent
recovery. It cannot satisfy a source that requires persistent subscribers, and
it does not make external effects atomic. Accepted-only reactions, sources,
services, transaction participants and delivery-reaction factories
cannot use this tracker. A continuous model factory may support transactions while
also constructing a separate eligible standalone instance.

**Summary.** In the durable path, completion records business progress at the
selected failure boundary, not just receipt into a queue. Handled in general
means the reaction finished its declared work, which can be volatile.
Transactional handlers can commit local state with operation completion;
external handlers require destination confirmation and idempotency. Both retain
unfinished work rather than acknowledging past it.

### 14. Preserve transactions

Suppose a warehouse transfer decrements one bin and increments another in one
database commit. Stockroom should not publish a misleading intermediate total.
This chapter distinguishes a source transaction, a processing transaction, and
a shared producer/journal commit. At the end of this chapter you will know how
a source transaction reaches the query whole, and how several steps commit
together.

#### Observe the source transaction in Stockroom

Run the persistent lesson and put two different products into one saved
`inventory.json`. The file synchronization step sends that snapshot's changes as one `/api/sql`
request, which the source runs as one SQL transaction. Its capture emits
one complete source transaction, and the query publishes the resulting batch
after applying both product mutations.

The `Saved reorder changes through query sequence ...` line identifies one
query emission, even when its batch contains two reorder operations.
`DeliveryRunner` completes those operations individually. A whole source
transaction and a whole reaction batch therefore remain distinct boundaries.
Use the transaction limits in `persistence.rs` when adapting the file to a
larger inventory.

#### Keep a source commit together

`SourceTransactionBuilder` assembles a complete committed group:

<!-- illustration: source-transaction -->
```rust
fn committed_group(
    changes: Vec<drasi_core::models::SourceChange>,
    transaction_id: bytes::Bytes,
    position: bytes::Bytes,
) -> anyhow::Result<drasi_contracts::source::transaction::SourceTransaction> {
    use std::num::NonZeroU64;

    let limits = SourceTransactionLimits {
        max_changes: NonZeroUsize::new(100).expect("positive limit"),
        max_bytes: NonZeroUsize::new(1024 * 1024).expect("positive limit"),
        max_duration_ms: NonZeroU64::new(5_000).expect("positive limit"),
    };
    let mut group = SourceTransactionBuilder::new(&component_id(758), limits)?;
    for change in changes {
        group.push(change)?;
    }
    Ok(group.commit(transaction_id, position)?)
}
```

Add `bytes = "1"` for this example. Call `commit` only when the source commit
is already known. `into_envelope` publishes the resulting group; replay uses
`into_replay_envelope`. The complete transaction is one graph-change envelope:
ordinary operations plus the current transaction-completeness metadata, not one
special payload record or independently acknowledged row envelopes.

If the source owns the database transaction, use `prepare` instead. The
`PreparedSourceTransaction` is inert: store its encoded bytes in the **same
source transaction** as the business changes, commit that transaction, and
only then call `confirm_committed`. A prepared value deliberately has no
publication API. On recovery, `SourceTransactionCodec::decode_committed`
validates a stored committed frame.

Bound count, complete encoded size, and assembly duration. Enforce the deadline
while waiting for source rows; a check on the next `push` cannot notice a
source that stalls forever. A rejected change poisons the entire assembly,
including its previously accepted prefix.

Transaction IDs and opaque source positions have
[size limits](../../../docs/reference/plugin-interface.md#service-and-provider-limits) that include framing and identity, not just row
payloads.

#### Configure the receiving query

Set `QueryExecutionSettings.source_transactions` to the accepted limits.
The input still uses the ordinary graph-change schema. Transaction mode requires
the current `drasi.source-transaction.v1` completeness metadata as well as
validating the operations and limits; matching data schemas alone do not prove
that a database transaction is complete. The receiving query requires atomic
publication.

All changes in a source group update query state and results in one processing
transaction. Input progress cannot advance through half of the group.
Changing admission limits to accommodate a larger group is different from
changing the grouped processing semantics.

A plain envelope batch, ordinary middleware expansion, or row-wise bootstrap
does not acquire this contract automatically.

#### Run several processing steps in one transaction

For a linear sequence of opt-in transformations, use `TransactionModel`:

```text
input -> [ decode -> normalize -> update application state ] -> output
          one transaction owner; no internal pipes
```

A `TransactionModelDefinition` gives the graph/component/output identity,
outbox capacity, and ordered `TransactionStepDefinition` values. Each step has
a stable ID, implementation identity, configuration version, and configuration.

For example, the decoder and parser from Chapter 5 can be registered through
`TransactionalContinuousModelRegistry::standard` and configured as two
`drasi.continuous-model/transactional-middleware` steps. Construction takes:

<!-- illustration: transaction-container -->
```rust
let model = TransactionModel::new(
    definition,
    registry,
    provider,
)
.await?;
```

Here `definition` is the linear-step definition, `registry` is an
`Arc<TransactionalContinuousModelRegistry>`, and `provider` is a complete persistent
state store. The
[transaction configuration example](../../../docs/reference/transaction-model.md#configure-a-sequence)
contains the full two-step definition.

Custom participants implement `TransactionalContinuousModel` through a
`TransactionalContinuousModelFactory`. Their `transform_in_transaction` method
receives a borrowed `TransactionContext` and returns one envelope. Filtering
returns an empty change set; expansion adds operations within that envelope.
Adjacent schemas must match exactly.

The context gives each step isolated state. Two steps using the key `"count"`
have separate counters and communicate through emitted records.
`derive` gives intermediate output the appropriate scoped identity and lineage.
The context exposes no independent begin/commit/rollback authority.

The container invokes the transaction-participant interface, rather than
ordinary lifecycle, timer, or worker hooks. Use configuration-only participants
whose mutable state is entirely in the supplied context. External effects and
background work belong outside this transaction.

The linear container requires persistent atomic storage and durable acknowledged
outputs. It is not an in-memory replacement for ordinary graph composition.
Query processing uses a complete query body with its full index bundle, not
a query squeezed into the restricted step-state interface. Containers cannot
be nested, and branches are not a linear transaction.

#### Commit a producer and its journals together

Separate-store output journals use the handoff and replay receipts from
Chapter 12. `SharedStorageGroup` is an opt-in alternative for one built-in
producer and its outgoing QoS journals sharing a proven Core transaction:

```mermaid
flowchart LR
    Input --> Group
    subgraph Group["One storage transaction"]
        Producer["Query, durable middleware, or linear transaction model"]
        Journal["Participating QoS journals"]
        Producer --> Journal
    end
    Journal --> Subscribers["Independent subscriber completion"]
```

Create the group from a dedicated `IndexBundle` owner. Its resource
is the producer's `StateStore` dependency. Create channels through the group
and declare them as resources with a dependency on that same group.
Use `SharedStorageGroup::resource()` for the group's handle; it carries the
`indexedState` claim that both the producer and a shared QoS pipe require.
Each participating edge names both the channel and shared owner:

<!-- illustration: shared-pipe -->
```rust
let pipe = channel.definition()
    .pipe(journal_resource_id, "alerts", SubscriptionStart::Earliest)
    .with_shared_storage(group_resource_id);
```

Capacity is reserved before processing, without holding the storage transaction
while waiting. Producer state, input progress, retained output, and participating
journal appends then commit together. Subsequent forwarding uses those committed
receipts instead of appending again.

A group has one processor and a [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits) number of active journals.
Only the participating journals join its commit; separate-store branches keep their
own handoff protocols.

Quiescing a healthy producer allows its journals to keep draining. Interrupting
active storage or losing a commit result can fence the whole group until cleanup
and reconstruction. Subscriber acknowledgement and retirement leases prevent
rebind from exposing half-finished progress changes.

**Boundary:** a shared commit covers the local producer and participating
journals. Cross-instance delivery, external effects and subscriber visibility
remain separate responsibilities.

**Summary.** Preserve the boundary that matters: one known source commit, one
linear processing transaction, or one producer/journal transaction. None implies
a graph-wide transaction. Stockroom now has the contracts needed to preserve
both input consistency and unfinished output.

### 15. Capstone: a recoverable Stockroom

Complete the application by recovering an alert that was committed and
delivered to retained storage but never handled. This is the critical interval
a simple "save query rows and restart" design misses. At the end of this
chapter you will have restarted Stockroom with an alert pending and seen it
handled exactly once.

#### Run the complete retained application

Use the same Stockroom project, `inventory.json`, and persistent implementation
you ran in Chapter 10. Start with the product at quantity 8 and a fresh directory:

```sh
cargo run --locked --features persistence -- --state ./state/held --hold-alerts
```

Lower quantity to 3 and save. The query processes your change, but the alert
reaction deliberately stops before handling the retained output:

```text
Alert retained but not handled. Restart without --hold-alerts to complete it.
```

Use Ctrl-C. In this deliberately held mode, Stockroom drains and stops its
source and query first, explicitly interrupts the held reaction, then awaits
terminal cleanup. It reports the interruption rather than calling it successful
delivery; the journal remains pending. Normal runs use graceful shutdown.

Restart without the hold option:

```sh
cargo run --locked --features persistence -- --state ./state/held
```

Keep the same directory and leave the file unchanged. Before delivery resumes,
the application reports:

```text
Saved reorders: []
Pending alerts in the output journal at open: 1.
```

No reorder is saved yet, but the journal holds one alert. The query committed
its low-stock row before the interruption, and the journal kept the output the
reaction had not handled. The retained output then reaches `DeliveryRunner`.
`SaveReorder` commits its state and completion:

```text
Saved reorder changes through query sequence 1.
Saved reorders: [{"sku":"bolts","quantity":3}]
```

The file synchronization step finds no new product changes to submit: the
alert came from the journal, not from a second run of the query.

Stop and reopen once more. With the journal already handled, the application
prints `No pending alerts in the output journal at open.` and waits for new
edits. Now restock the product and confirm `Saved reorders: []` after completion.
Its stored state is observable; an empty query result alone would not
prove that the reorder was removed.

This is a controlled interrupted-handling and reconstruction exercise, not
a simulation of disk loss, every crash instruction, or every network failure.
It performs no remote replenishment request. An external destination still
needs the confirmation protocol from Chapter 13.

#### Follow one accepted input to completed work

The persistent path has several commits, not one transaction across the graph:

| Boundary | What it commits or establishes | What can still be unfinished |
|---|---|---|
| Source database transaction | Changed products and their source-journal entry | Query processing |
| Atomic query processing transaction | Query indexes, input checkpoint, live rows, result sequence and outbox | Forwarding to outgoing journals and subscribers |
| Outgoing journal acceptance | A retained delivery obligation for its subscriber | Business handling |
| Transactional reaction operation | One business mutation and its completion record | Later operations in the batch |
| Completed reaction batch | All operations promised by that reaction | Unrelated branches or external work outside its contract |

SQLite's file synchronization groups one saved snapshot's mutations in a known
database commit. The source emits **one complete transaction envelope** containing
ordinary graph operations plus completeness metadata. The receiving query is
explicitly transaction-enabled with matching limits, so it does not publish a
half-applied source group. A snapshot load or arbitrary envelope batch does not
acquire that guarantee simply by containing several rows.

For one query input, processing proceeds in this order:

```text
source commit and retained input
  -> atomic query commit
  -> publish query results and committed QuerySourceProgress
  -> forward output to every required branch
  -> delivery-completion callback (downstream acceptance, not business completion)
  -> finish any continuations belonging to this same input
  -> optional graph handled-input progress and upstream Handled acknowledgement
```

Query committed progress can be visible before output forwarding finishes.
The graph's upstream delivery acknowledgement cannot pass unfinished forwarding
or continuations. A crash after query commit therefore replays retained output,
not the business calculation; journal replay receipts resolve a handoff whose
acceptance was recorded but whose confirmation was lost.
Downstream subscribers have their own concurrent handling/acknowledgement path.
Their work may finish before or after the producer receives an acceptance; that
acceptance does not itself prove their business completion.

These are owner-specific boundaries. They do not provide a universal mapping
from arbitrary source counters to every output. To reason about final completion,
first establish a finite accepted-input cut, stop new producers, account for
scheduled work, and use the actual owners' progress/completion evidence. The
held alert in this chapter supplies a concrete controlled boundary; quiet
output alone does not.

#### Explain every successful return

The application has several independently meaningful successes:

| Return or observation | Meaning |
|---|---|
| SQLite transaction completion | The product changes and source-journal entry committed together |
| Query checkpoint and result position | Query processing committed through that input |
| Outgoing journal acceptance | Query output is retained for its required subscriber |
| Transactional handler completion | Business state and that operation's completion committed together |
| Reaction batch completion | Every operation in that delivered batch completed |
| Configuration receipt | A definition and its identities were accepted, not necessarily constructed or started; durability depends on the store |
| Awaited shutdown | The reported owners completed cleanup; it is not retroactive proof of every business effect |

This table is also the basis of the application's external API. An endpoint
that returns after admission should promise admission. If it promises completed
replenishment, it must wait for or expose a way to establish that later boundary.

#### Test the failure windows that matter

Run the capstone's tests in your copied project:

```sh
cargo test --locked --features persistence held_alert_recovers
cargo test --locked
```

Application qualification goes beyond those examples. Exercise each boundary
with the state store and destination you deploy:

| Failure window | Required result |
|---|---|
| Admission response is lost after commit | The same session, sequence, and content resolve to the original receipt |
| Query fails before commit | Input progress does not skip uncommitted state |
| Query commits before output confirmation | Retained output replays without recomputing its business change |
| A later operation in a batch fails | Completion remains the successfully handled prefix |
| A transactional commit's outcome is unknown | The reaction stops instead of retrying; reopening its runner from storage resolves the outcome |
| A bootstrap edge's declared facts do not match | The edge stays unbound and the subscriber reports a binding failure instead of starting without initial data |
| A destination is unavailable | The graph retries the reaction's input in place, and the reaction reports Degraded health until delivery succeeds |
| External effect succeeds but response is lost | Destination idempotency/lookup resolves the original operation |
| Snapshot loading is interrupted | Incomplete initialization is not declared complete |
| A required subscriber stalls | Lossless capacity backpressures instead of discarding its work |
| Shutdown or replacement times out | Old ownership remains tracked; a competing owner is not opened |
| Configuration acceptance is uncertain | The same request identity resolves the accepted revision |
| Recovery sees incompatible or damaged state | Startup fails explicitly rather than resetting silently |

Test meaningful input semantics too: duplicate full upserts, patch updates,
identity-only deletes, equal-valued rows with different identities, stale
source times, grouped totals, and temporal retractions.
Exercise both current-thread and multi-threaded Tokio runtimes when supporting
both hosts.

Measure boundedness under the intended workload. Include full envelope sizes,
retained membership, outbox growth, component-local expansion, backend memory,
and cleanup latency. A queue capacity is not an RSS bound; a fast demonstration
is not a production throughput or availability guarantee.

#### Operate a failed deployment without destroying evidence

When Stockroom cannot resume, first capture the desired revision, observed
component generations, retained error causes, and the relevant source, query
and reaction progress. Determine which owner still owes work.

Repair missing factories, credentials, or unavailable resources before changing
the saved definition. Resolve uncertain admissions and effects using their
original identities. Retry reconciliation only after the required ownership
and cleanup boundary permits it.

If a semantic change needs a rebuild, establish that the source can supply the
necessary data and that pending output is preserved or explicitly retired.
Preserve the original state and identity while diagnosing startup. A reset,
new namespace, or state deletion is a separate recovery decision with its own
data-retention requirements.

Back up configuration, keys, processing stores, and any required upstream
history as a coordinated recovery plan. A saved topology alone does not
contain products, pending alerts, or remote orders. Restoring one store to
an older position while leaving related completion state ahead can invalidate
the recovery boundary.

#### Choose the simplest sufficient deployment

A disposable live view can use the first program's bounded in-memory path.
A restartable calculation also needs source replay, suitable query storage,
and coordinated bootstrap. Reliable handling adds retained output and real
reaction completion. Saved deployments add reconstructible factories, resource
recipes, and protected configuration persistence.

Use separate processes when their failure boundary is required, not as a
substitute for those contracts. There is no general graph-wide transaction,
automatic exactly-once external effect, unlimited replay window, or
distributed active-active runtime.

**Summary.** Stockroom is recoverable when every accepted input and committed
output remains owned until its promised boundary completes. That principle
connects the first source, the query, the journals, the alert reaction, and the
host.
It is the basis for extending the application without weakening its guarantees.

## Part IV - Build a deployable application

### 16. Turn components into reusable factories

The first Stockroom constructs Rust objects directly. Deployment requires a
reproducible recipe: which implementation, which configuration, and which
resources should create each object. Refactor those choices without changing
the application's data contracts. At the end of this chapter Stockroom's
components will be created by factories from specifications, with identities
the library assigns.

#### Follow the factory-backed Stockroom

The [managed lesson](stockroom/src/managed.rs) builds the same file source,
query, and alert reaction from factories. It adds two small factories:
`FileFactory` builds the source from its path setting, and `AlertFactory`
builds the handled in-memory result view. The query uses the query plugin's
factory: the lesson registers the plugin's factories with
`plugin.register_factories`, so the query's kind, `drasi.continuous-model/query`, is
available by name.

Run `cargo test --locked --features management configuration_reopens` to build
and exercise this path before changing it. The test seeds the instance from a
graph definition, closes it, opens it again without seeding, and verifies that
the query plugin accepts a changed query text as a planned update. It also
renames a source and verifies that the name and its assigned UUID survive
reopening. Construction support alone does not authorize updates. Chapter 17
runs the saved-configuration path interactively.

#### Let the library assign component identities

An application should normally supply names and let Drasi allocate UUIDs.
The instance's `allow_external_component_ids` option is false by default and
cannot be changed by a component or a creation request. The direct-object
lessons opted in only because those objects already had IDs.

A graph definition names each component and usually leaves its ID out:
DrasiLib allocates the IDs when it compiles the definition (Chapter 17). An
entry may also give its own `id`. Renaming such a component in a definition
keeps its identity and data; renaming one without an `id` removes it and adds a
new component. For a batch built in
code, `with_component_batch_factory` accepts a metadata-building closure on the
memory-backed builder, and `create_components` accepts one on an existing
instance. The closure receives a `ComponentIds` allocator. Allocate each new ID
once, then use it consistently in the descriptor and edges, as Chapter 18's
[live webhook](#add-a-new-alert-destination-while-running) does. Prepare
factory specifications there, not initialized objects or database connections.

A component's ID must stay the same while its stored data is to remain its
own: data is keyed by ID. A persistent configuration store keeps every ID it
allocated, so an instance that reopens it finds its components' data again.
The memory configuration store keeps nothing, so each start seeds the instance
from its definition again and, by default, allocates new random IDs. For that
case, turn on **predictable component IDs**: a new component without an `id`
then gets an ID derived from what makes it the same component, a hash of the
instance ID, its name, its kind, the state fingerprint its factory declares
(the settings its stored data depends on; see
[Implement an application factory](#implement-an-application-factory) below),
the IDs of its producers and the name and kind of each store it is bound to:

<!-- excerpt: stockroom/src/managed.rs#predictable-ids -->
```rust
let core = DrasiLib::builder()
    .with_id("stockroom-managed")
    .with_component_logging(crate::component_logging()?)
    .with_component_factories(factories)
    .with_management_resources(Arc::new(resources))
    .with_predictable_component_ids(true)
    .with_definition_yaml(definition(path, query)?)
    .build()
    .await?;
```

The option only chooses how a new component's ID is allocated: a persistent
store's components keep their stored IDs, and an export never writes a
predictable ID. With it, a component whose state fingerprint has not changed
gets its ID back on every start and finds its data again. One whose state
fingerprint changed is a new component with a new ID, and so is every component
that reads it, because a producer's ID is part of its subscribers' IDs. The
data the old IDs held in a persistent store is pruned at the next start
([Chapter 17](#prune-data-no-component-owns)).

A component that keeps data in a persistent store requires
`stableComponentIds` of its scope. A persistent configuration store provides it,
predictable component IDs provide it, and an authored `id` provides it for one
component. Without any of them, the definition is refused at the setting that
places the component's data in that store, usually its `stateStore`, and the
refusal names these three ways out.

**Try it.** Run
`cargo test --locked --features management predictable_ids -- --nocapture`.
The test seeds the managed definition three times on the memory store, the
third time with a different query text:

```text
Same definition: every component keeps its ID.
New query text: alerts gets a new ID.
New query text: inventory keeps its ID.
New query text: low-stock gets a new ID.
```

The query text is part of the query's state, so `low-stock` is a new component,
and `alerts` reads it, so it is new too. The file source reads nothing that
changed.

The configuration owner accepts those assignments, names, references and a
receipt before invoking component constructors. A matching request retry returns
the original assignments, even if a component has since been deleted; it does
not create the component again. A new component using an old name receives a
new identity. Factory code uses `ConstructionContext.component_id` rather than
deriving an ID from a name or hard-coding the first lesson's example UUID.

Names, IDs, stream names and data namespaces remain separate. The managed file
factory accepts the assigned ID and the stream DrasiLib names for its `out` port,
but continues emitting Product elements in the `inventory` dataset, including
after a component rename.

This lesson persists **configuration**, while rebuilding its query state from
the file. The `--state` lesson persists **processing and completion**. They
teach separate ownership choices; enabling one does not silently enable the other.

#### Replace a constructor with a specification

Use the query plugin's factory for `low-stock`:

<!-- illustration: query-factory -->
```rust
let mut factories = FactoryRegistry::standard();
query_plugin()?.register_factories(&mut factories)?;
let factory = factories
    .get_by_name("drasi.continuous-model/query", None)?
    .clone();
let indexes = ResourceId::try_new("query-indexes")?;
let mut specification = factory.specification_from_config(
    component_id(757),
    serde_json::json!({
        "query": LOW_STOCK,
        "language": "cypher",
        "stream": "low-stock/out",
        "outboxCapacity": 128,
        "recovery": "strict"
    })
    .into(),
)?;
specification
    .dependencies
    .insert("indexes".into(), vec![indexes.clone()]);
```

The factory produces the query's exact descriptor and configuration schema.
The application supplies the state store from Chapter 10. Its handle carries
the store's capabilities, so binding can check the query's requirements:

<!-- illustration: provider-resource -->
```rust
let handle = QueryStateStoreResource::handle(ResourcePurpose::StateStore, provider.clone());
batch = batch
    .declare_resource(ResourceSpecification {
        id: indexes.clone(),
        purpose: ResourcePurpose::StateStore,
        ownership: ResourceOwnership::Graph,
        binding: "query-indexes".into(),
    })?
    .provide_resource(indexes, handle)?
    .component(
        ComponentName::try_new("low-stock")?,
        specification,
        factory,
    );
```

`QueryStateStoreResource::handle` carries the store's claims.
When building a handle for a service over the store yourself, attach
`.with_claims(state_store_claims(provider.as_ref()))`. For example, a
processing-state handle needs the store's `indexedState` claim; the graph
refuses a required service that the handle does not claim.
The declared query's `indexes` binding also requires `indexedState`. An
application-wide `storage` binding alone requires neither storage service;
each component states which service its dependencies use.

The factory path replaces the directly constructed query, rather than adding another
`low-stock` component. Retain its existing stream and connections.
The factory creates the graph-owned query with delivery tracking and the
enclosing instance scope. Its results reach the application only through the
reactions connected to it.

Register factories with `with_component_factories` on the builder when preparing
a managed host. Reuse the same registered factory `Arc` for bindings in a live
graph; another object with an identical implementation name is not automatically
the same factory owner.

The implementation version identifies code. The configuration version identifies
the recipe shape. Neither is a record-schema version, component generation,
or logical output sequence.

#### Implement an application factory

A custom `ComponentFactory` follows the same separation:

| Stage | Responsibility |
|---|---|
| Descriptor and schema discovery | Describe role, ports, implementation, configuration fields, and dependencies without I/O |
| Validation | Reject invalid configuration, scope, resource roles/types, and cardinality before acquisition |
| Description | Declare, without I/O, the guarantees the component will have, from its configuration and bound resources |
| Construction | Use the assigned UUID, supplied configuration and bound resources to create a component, without starting processing |
| Initialization | Prepare the object's lifetime resources once, after required binding |
| Activation | Perform repeatable start/readiness work under graph lifecycle ownership |

`declare` is required. It receives a `DeclareContext`: the component
specification, its name, its configuration with every secret replaced by its
reference text, its inputs, and the claims the resources bound to each slot
provide. It must not construct anything, acquire resources or perform I/O. The
graph uses the result to check slots against their resources and edges against
their peers ([Chapter 5](#declare-what-a-component-guarantees)), then compares
it with the created component's own `claims()` and `description()`; a mismatch
is a creation failure. A factory whose instances claim capabilities also
publishes `kind_capabilities`, the lists of what any instance of its kind may
provide or require; a claim outside them is a defect of the factory and fails
creation. Stockroom's file factory claims nothing, so it keeps the default empty
lists, and it calls the same function as the component, so the two cannot drift
apart:

<!-- excerpt: stockroom/src/managed.rs#describe-file-factory -->
```rust
fn declare(&self, _context: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
    Ok(file_source_declaration())
}
```

`ConstructionContext` contains the component specification, enclosing identity,
resolved configuration, and declared resources. A factory asks for resources
by dependency name and concrete type; it does not search the host for an
arbitrarily named global object.

`ComponentCreationError` distinguishes retryable acquisition failures from
terminal invalid definitions. An unavailable service can be repaired and
retried; a bad descriptor needs correction.

A factory that a graph definition can name also implements
`specification_from_config`. DrasiLib calls it with the component's assigned ID
and the settings the definition gives it, together with the settings DrasiLib
derives from the graph, and the factory returns the complete specification:
descriptor, role, completion and settings. The file factory's version is:

<!-- excerpt: stockroom/src/managed.rs#file-specification -->
```rust
fn specification_from_config(
    &self,
    id: ComponentId,
    configuration: ConfigurationValue,
) -> anyhow::Result<ComponentSpecification> {
    Ok(ComponentSpecification {
        descriptor: source_descriptor(id)?,
        role: ComponentRole::Source,
        completion: None,
        implementation: self.0.implementation.clone(),
        configuration_version: self.0.configuration_version,
        configuration: literal_settings(configuration)?,
        dependencies: Default::default(),
    })
}
```

Its schema marks `stream` as derived (`"x-drasi-derived": "stream"`), so an
author never writes it: DrasiLib names the stream of the `out` port and passes
it in. A factory without this method still works from code, with an explicit
specification, but a definition that names its kind is refused.

Implement `configuration()` on components that can describe their settings.
The graph captures it at construction and reconfiguration boundaries.
Keep configuration stable during processing. Report a missing getter as
unavailable so the host retains the external binding.

A factory's `declare` also returns the configuration's **fingerprints**
(`Fingerprints`): a state fingerprint of the settings the component's stored
state depends on, and a runtime fingerprint of the settings its object is built
from. DrasiLib plans every change of a component from them; a setting in
neither is one a running object may take. A factory that returns none gets
DrasiLib's fallback, by which every change rebuilds the component and resets
its state: being able to construct a component does not mean that a running
one can be changed. Chapter 18 plans and applies a change to Stockroom's alert
reaction.

The managed lesson's `FileFactory` reads its saved path and stream settings
and constructs the file source; `AlertFactory` constructs the in-memory view reaction with an
optional `label` setting.
An admission-backed source or transactional reaction follows the same pattern with
declared QoS or completion resources. Keep live handles out of serialized
configuration and save the recipes that reconstruct them.

#### Declare resource ownership and dependencies

Use the declaration/handle and lifetime model from
[Name resource owners before sharing them](#name-resource-owners-before-sharing-them).
Here factories make those requirements discoverable and reconstructible.

Use `ResourceRequirement::exactly_one::<T>` when a factory needs one typed
resource. Other cardinalities must be explicit. Dependencies can represent
storage, middleware, bootstrap, secrets, source progress,
retained pipes, or application-defined services.

For dependent resources, declare `resource_dependency` with the required role.
A journal depending on `SharedStorageGroup` is one example. Constructors receive
only the declared prerequisite handles; construction follows dependency
order, and cleanup runs in reverse.

Replacing a prerequisite reconstructs its transitive users when required.
Failed dependent cleanup retains the prerequisite owner. Preserve that dependency
lifecycle and identify shared ownership through the handles themselves.
`with_shared_identity` is for wrappers around the same underlying service, not a
way to claim that independent services share a transaction.

`ResourceConstructor::construct_with_dependencies` serves direct graph
construction. `ManagementResourceResolver::resolve_with_dependencies` serves
saved recipes. Acquisition has a bounded deadline, so partially acquired
sockets, files, and workers must remain cancellation-safe. A timeout does not
authorize leaking the partial owner and constructing a second one.

#### Resolve credentials and secrets explicitly

Credentials are contextual authentication material; secrets are named values.
Both come from resource plugins, which the host constructs and binds to the
graph as resources:

| Resource role | Resource trait | Graph resource purpose |
|---|---|---|
| `secretStore` | `SecretStore::get_secret(name)` returns a `SecretValue` | `SecretStore`; resolves `secret:NAME` and `secret-json:NAME` references |
| `identityProvider` | `IdentityProvider::get_credentials(&CredentialRequest)` returns `Credentials` | `Identity`; supplies credentials to components that declare them |

Use a published resource plugin, such as the file secret store
(`drasi-secret-store-file`, kind `drasi.secret-store/file`), or write one with
`drasi-plugin-sdk` and link it into the application
([Chapter 24](#24-write-services-and-providers)). The example below uses the
file secret store and `stockroom.identity-provider/warehouse-identity`, an identity provider
from Stockroom's own plugin; read it as any published identity provider until
[Write an identity provider](#write-an-identity-provider) writes it. It
requires `drasi-host-sdk` and `drasi-secret-store-file`, and the starter's
development dependencies compile-check it.

Register the plugins statically, construct named resource instances, and give
the resulting resolver to the managed host:

<!-- illustration: provider-instances -->
```rust
use drasi_secret_store_file::FILE_SECRET_STORE;
use drasi_host_sdk::{
    management::{HostManagementResources, ProviderSelector},
    plugins::PluginLibrary,
    PluginRegistry,
};

let mut registry = PluginRegistry::new();
registry.register_plugin(PluginLibrary::from_definition(
    drasi_secret_store_file::plugin()?,
)?)?;
registry.register_plugin(PluginLibrary::from_definition(
    crate::extensions::plugin()?,
)?)?;
let resources = HostManagementResources::new(
    &registry,
    Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
)?
.with_provider_instance(
    "secrets",
    ProviderSelector::new(FILE_SECRET_STORE, 1)
        .with_literal("path", secrets_file.to_string_lossy()),
)
.await?
.with_provider_instance(
    "warehouse-identity",
    ProviderSelector::new("stockroom.identity-provider/warehouse-identity", 1).with_reference(
        "token",
        "secrets",
        "secret:warehouse-api-token",
        true,
    ),
)
.await?;
let core = DrasiLib::builder()
    .with_management_resources(Arc::new(resources))
    .build()
    .await?;
```

`with_provider_instance` creates and opens each resource immediately; the
instance stays open as long as the resolver. A secret store's own configuration
may reference only the environment (`env:NAME`). Identity providers may also
reference secret stores registered before them, so the identity provider's
`token` is resolved once from `secrets` when the provider is constructed.
Rotating that token takes a new provider instance or a provider that re-reads
its source.

For component configuration, keep secrets as unresolved references:

<!-- illustration: secret-reference -->
```rust
let token = ConfigurationValue::Reference {
    resource: ResourceId::try_new("warehouse-secrets")?,
    key: "secret:warehouse-api-token".into(),
    secret: true,
};
```

`warehouse-secrets` is a declared `SecretStore` resource. Its saved resource
entry names a host instance, or a resource kind and configuration that the graph
constructs for that resource and closes with it:

```json
{"kind": "secretStore", "provider": "secrets"}
```

A secret configuration field requires a secret reference to such a resource,
not a plaintext literal. `secret:NAME` resolves to a string and
`secret-json:NAME` to parsed JSON. Resolution also requires the correctly typed
resource: the `secretStore` entry produces a `ConfigurationResolverResource`
around the Host SDK's `SecretStoreResolver`, while a `configuration` entry
has no settings and resolves only environment values. Each resolution is
one provider request during construction, and the host caches nothing. A
process-local batch can instead provide the `SecretStore` handle itself, as the
persistent lesson does with `HostConfigurationResolver::with_secret`.
Resolved values are runtime configuration, not values to copy back into saved
resource entries or logs.

Changing a secret does not automatically refresh existing network connections.
Define reconnect or refresh behavior in the component's lifecycle.

#### Supply credentials to a component

**Host profile: optional identity resources.** This is separate from the
construction-time secret references above; it is not required by the managed
file lesson.

A component receives credentials through an optional `identity` dependency of
concrete type `drasi_host_sdk::plugins::IdentityResource`; another Identity
resource is not interchangeable. Declare it with an `identity` entry that names
the provider and an optional fixed context:

```json
{"kind": "identityProvider", "provider": "warehouse-identity", "context": {"audience": "warehouse"}}
```

The fixed context overrides properties that the component supplies.
The factory declares how the component receives credentials:

| Factory declares | The component receives |
|---|---|
| `HostServices::activation_credentials` | Credentials for its configured hostname and port on every start and on an erasing dispose, through `StartContext::credentials()` |
| `HostServices::credentials` | A `CredentialService` in `ServiceBindings::credentials`, for requests with its own bounded context from start until stop completes |

The MySQL and SQL Server stored-procedure reactions, for example, declare
start-time credentials for their configured endpoint. A long-running component
refreshes an expiring token through the service instead:

<!-- illustration: credential-request -->
```rust
let request = drasi_plugin_sdk::CredentialRequest::new()
    .with("hostname", "warehouse.internal")
    .with("scope", "inventory.read");
let (username, token) = service.request(request).await?.try_into_auth_pair()?;
```

Requests are [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits) in size and in how many one component has in
flight. The host caches nothing, so every request reaches the provider;
a provider that issues tokens owns their cache. Outside the activation a
request fails with `CredentialErrorKind::Closed`. `try_into_auth_pair` refuses
certificate credentials with `UnsupportedCredentials`, so a component without
certificate support fails its start with a clear, value-free error. Provider
errors and oversized credentials are rejected without falling back to literals
or a previous credential.

Only private activation state receives the acquired values. The component's
declared configuration, graph identity and saved recipe remain unchanged.
Changing a `ConfigurationValue` secret reference does not refresh credentials;
use the identity resource. Start-time credentials do not reauthenticate an
already open connection without a stop and start. A coordinated source passes
its identity dependency to the coordinator it creates; unpaired bootstrap
providers receive no identity. See
[Identity and credentials](../../../components/host-sdk/README.md#identity-and-credentials).

**Summary.** Factories describe how to construct components; resource recipes
describe how to obtain their real dependencies. Keep configuration, identity,
and ownership separate. The application can now be represented as reconstructible
definitions rather than a collection of opaque Rust objects.

### 17. Save and restore an application

Processing state lets Stockroom recover its data. Saved desired configuration
lets the host reconstruct the application that owns that data, including
definitions that were accepted but failed to start. At the end of this chapter
Stockroom will save its configuration in an encrypted store and restore it at
the next start.

Every initialized `DrasiLib` owns its accepted configuration, including the first
in-memory Stockroom. The default private memory store forgets that configuration
when the instance is destroyed. Supplying a durable store makes the accepted
definitions and UUID assignments survive reopening; it does not change who
owns configuration.

Describe a saved application with a graph definition
([Chapter 9](#9-connect-external-systems)): one YAML document that names each
component, the kind that builds it, its settings and what it reads. DrasiLib compiles it with the registered factories and allocates the IDs,
ports, streams and connections itself. A new instance is seeded from a
definition; an existing instance applies one as its new desired state
(Chapter 18). Code that builds specifications itself uses the lower-level
calls: `create_component` for one factory declaration, `create_components` for
a process-local batch, and `create_managed_component` or
`create_managed_components` for reconstructible recipes with an explicit
revision and request ID. A missing factory can leave an accepted declaration
waiting, and a constructor can fail after acceptance. Acceptance is not
readiness.

`GraphConfigurationSnapshot::reconstructible_topology()` exports explicit
component, resource and pipe recipes with their original secret references.
It rejects opaque external bindings instead of inventing settings. Restore on
a clean instance with the same factory registry and resource resolver.
The [source-time merger](../../../docs/reference/time-merge.md) supplies a standard
versioned factory and Host/Server storage recipe. Pinned provider versions must
match, and its durable mode needs independent persistent atomic storage.

#### Run a saved configuration

Create a private 32-byte configuration key once:

```sh
cargo run --locked -- keygen stockroom.key
```

`keygen` uses the operating system's cryptographic random generator, creates
the file exclusively, and refuses to overwrite an existing key. Unix files
are created with owner-only permissions. On Windows, use a directory restricted
to your account; that platform remains unqualified by these walkthroughs.
The key file is ignored by the starter's Git rules. Preserve it outside version
control and with your backups.

With the original product at quantity 8:

```sh
cargo run --locked --features management -- managed ./state/managed stockroom.key 10
```

The optional argument is named `threshold`. It sets one **global query threshold**
of 10 in place of each product's `minimum` for this managed query; it leaves
the input file's minimum fields unchanged. Quantity 8 now appears in the
low-stock view. Stop with Ctrl-C, then omit the threshold:

```sh
cargo run --locked --features management -- managed ./state/managed stockroom.key
```

The threshold is still 10: the accepted definition, not a newly generated
startup default, was restored. The printed configuration revision is unchanged.
This lesson preserves its saved query. Supplying the accepted threshold again
is harmless; a different threshold is rejected with an explanation instead of
being mistaken for a new component.
Do not use a different threshold to update an existing deployment.
To try a different initial threshold, stop and use a separate configuration
directory, such as `./state/managed-five`, with threshold 5. Keep the original
directory to reopen its accepted threshold 10 definition.

The running process continues to watch `inventory.json`. The saved definition
contains its absolute path; keep that file available at the same path when
reopening, or deliberately update the source recipe.

This exercise's in-memory query store rebuilds rows from the file. It does
not restore historical results or effects; those belong to the processing
recovery path in Part III.

#### Describe the application as a graph definition

The managed lesson's definition is:

<!-- excerpt: stockroom/src/managed.rs#stockroom-definition -->
```rust
/// The managed Stockroom as a graph definition: each component by name,
/// the kind that builds it, its settings and what it reads.
fn definition(path: &Path, query: &str) -> anyhow::Result<String> {
    Ok(format!(
        r#"
version: 1
stateStores:
  query-state: {{kind: drasi.state-store/memory}}
sources:
  inventory:
    kind: stockroom.source/file
    config: {{path: {path}}}
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    stateStore: query-state
    inputs: [inventory]
    config: {{query: {query}}}
reactions:
  alerts:
    kind: stockroom.reaction/alerts
    inputs: [low-stock]
    config: {{label: low-stock}}
"#,
        path = serde_json::to_string(path)?,
        query = serde_json::to_string(query)?,
    ))
}
```

For the default threshold the generated document reads:

```yaml
version: 1
stateStores:
  query-state: {kind: drasi.state-store/memory}
sources:
  inventory:
    kind: stockroom.source/file
    config: {path: "/home/you/stockroom/inventory.json"}
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    stateStore: query-state
    inputs: [inventory]
    config: {query: "MATCH (p:Product) WHERE p.quantity < p.minimum RETURN p.sku AS sku, p.quantity AS quantity"}
reactions:
  alerts:
    kind: stockroom.reaction/alerts
    inputs: [low-stock]
    config: {label: low-stock}
```

Each section holds components of one role, keyed by name. `kind` names a
registered factory, `config` holds that factory's own settings, validated
against the schema it publishes, and `inputs` names the components a component
reads. `stateStores` declares a named store, here an in-memory state store, and the
query names it as the place for its state. The document names no ID, port,
stream or connection: DrasiLib derives them from the factories, and fills in
the settings a factory marks as derived, such as the file source's `stream`.
A query is a continuous model like any other: its kind is `drasi.continuous-model/query` and
its settings are the query plugin's.

A value can also be a reference that DrasiLib resolves at every start:
`${env:NAME}` reads an environment variable, `${param:NAME}` a parameter this
run supplies with `DrasiLibBuilder::with_parameters`, and `${secret:NAME}` a
secret store's value. A component the program builds itself is declared with
`kind: drasi.<role>/application`, its inputs and graph settings, and the program
supplies its constructor by name with `with_application_component`; DrasiLib
calls the constructor with the ID, streams and resources it assigned. Read a
document with `GraphDefinition::from_yaml` or `from_path` (the
`GraphDefinitionExt` trait), write one with `to_yaml`, and get the JSON Schema
of every kind registered with an instance from `definition_schema`.
`export_definition` writes the instance's current configuration back as a
definition. It keeps every structural field the author wrote, even one equal to
its default, such as an input's `initialState: true`, so a definition you
export, edit and apply again changes only what you edited. It writes no
generated component, port, stream or secret value, and leaves out the
components a host owns: a host program declared with
`DrasiLibBuilder::with_host_owner` adds and removes its own components and
stores with `DrasiLib::apply_host_change`, and an author's definition never
names or removes them.

[Seeding from a definition](../../../docs/reference/managed-configuration.md#seeding-from-a-definition)
and [exporting a definition](../../../docs/reference/managed-configuration.md#exporting-a-definition)
describe both directions in full. A definition is stored as reconstructible
recipes: it can name only factories that build specifications from settings,
and application components, never an object built beforehand.

The configuration owner validates and normalizes the representation without
opening external services.
A serialized object name cannot recreate an `Arc`, a worker, or a live database
transaction. Keep actual bindings outside the persisted document.

`ManagementResourceResolver` translates saved resource configurations into
actual handles. It owns application-specific policy such as allowed paths,
resource selection, credentials, and recovery-domain validation. Wrapping
another resolver must preserve those checks.

#### Choose memory or durable configuration

The builder's `with_component_factories`, `with_management_resources` and
`with_configuration_store` set the factories, the resource resolver and an
optional configuration store. Omitting the store selects the private memory
store; it does not disable management or allow a separate caller to mutate the
graph's configuration behind its owner.

| Choice | Can it survive a process restart? | What it may contain |
|---|---|---|
| Default memory configuration | No | Accepted definitions plus process-local factory and object bindings |
| Durable configuration store | Yes, under the store's guarantee | Reconstructible factory, resource and pipe recipes |

A durable store refuses components added on the builder with
`with_components`; seed it from a definition instead. The definition seeds the
instance only when the store holds no configuration for it. Otherwise the
stored configuration is used and the definition is ignored, so the builder
never changes configuration that already exists. With the memory store, the
definition always seeds the instance.

The managed lesson's builder:

<!-- excerpt: stockroom/src/managed.rs#managed-builder -->
```rust
let core = DrasiLib::builder()
    .with_id("stockroom-managed")
    .with_component_logging(crate::component_logging()?)
    .with_component_factories(factories)
    .with_management_resources(Arc::new(resources))
    .with_configuration_store(store)
    .with_definition_yaml(definition(path, &query)?)
    .build()
    .await?;
```

Here `factories` is the registered `FactoryRegistry`, `resources` is the Host
SDK's `HostManagementResources`, a `ManagementResourceResolver` that turns the
definition's memory store into a state store, and `store` is an
`Arc<dyn ConfigurationStore>`. Use the same instance identity in every run.
`seed_outcome` reports whether the definition seeded the instance
(`SeedOutcome::Seeded`) or the stored configuration was used
(`SeedOutcome::Stored`). The lesson compares a threshold given on a later run
with the stored query instead of silently ignoring it:

<!-- excerpt: stockroom/src/managed.rs#seed-outcome -->
```rust
if let SeedOutcome::Stored { .. } = core.seed_outcome() {
    // The stored configuration is used; this run's definition was ignored.
    if threshold.is_some() {
        let current = core.desired_configuration()?;
        let saved = current
            .desired
            .topology
            .components
            .iter()
            .find(|component| {
                component.descriptor.is_continuous_query()
            })
            .context("saved Stockroom definition has no query")?;
        let ComponentConstruction::Factory(spec) = &saved.construction else {
            anyhow::bail!("saved Stockroom query requires a factory recipe");
        };
        ensure!(
            spec.configuration.get("query")
                == Some(&ConfigurationValue::Literal(serde_json::json!(query))),
            "this lesson preserves the saved query; use its accepted threshold or a new configuration directory"
        );
    }
}
```

The separate `drasi-config-store-redb` crate provides encrypted configuration
persistence. Add:

```toml
drasi-config-store-redb = { path = "../drasi-core/components/config_stores/redb" }
```

Open `RedbConfigurationStore::new(path, key)` with an externally supplied
32-byte key and pass it to the builder. Retain the key outside the database and
preserve it across restart. Configuration encryption does not encrypt query
indexes, journals, backups, or every other file in the state directory.

The [managed Host example](../../../components/host-sdk/examples/managed_instance.rs)
shows concrete store opening, key-file ownership, and factory registration.
The storage implementation remains outside drasi-lib; the library depends
on the configuration-store contract.

#### Accept a revision, then reconcile it

Configuration acceptance and runtime convergence are two separate outcomes.
Here **convergence** means that the running objects and their bindings match the
accepted definition. The owner performs that work through **reconciliation**.
Neither word means "all business data has been processed."
The store accepts the definition and an idempotency receipt **before**
construction and lifecycle effects. That acceptance is durable only when the
selected store says so.

On the first managed startup the store is empty, so the builder seeds it: it
compiles the definition, allocates every component ID, and commits the desired
state in one request before any component is constructed. The lower-level
creation calls record the IDs they assigned in `receipt.creation`, with the
creation-time names.
For a single JSON-friendly declaration, `ComponentDefinition.id = None`
requests assignment. An explicit ID is allowed only if the instance creator
enabled external IDs. For mixed changes, `apply_configuration` accepts a
`ConfigurationRequest` containing new additions and optionally a replacement
definition for existing members.

Use `apply_definition` to move an existing instance to a changed definition.
DrasiLib matches the definition's components with the current ones by name,
diffs the two and records one configuration change: a component the definition
omits is removed, with everything it holds; a new one is created; and a changed
component is updated by the plan its factory gives, as Chapter 18 shows.
`ApplyMode::Merge` adds and updates without removing anything, and
`preview_definition` computes the change without committing it. An apply,
merge or preview can carry one-time directives (`ApplyOptions::directives`):
`Directive::Replace` recreates the named components even if they are
unchanged, `Directive::Restart` restarts them without rebuilding them, and
`Directive::Retire` authorizes abandoning the work of the recovery domains the
request removes: the sets of owners whose saved progress, state and output
must stay consistent with each other
([Chapter 18](#preserve-recovery-domains)).

Before it commits anything, the configuration owner checks that the proposed
configuration can work. Each kind publishes four capability lists: what every
instance provides, what every instance requires, and what an instance may
provide or require depending on its settings. Each component's factory
`declare` gives its claims and fingerprints for its settings as this request
resolves them (Chapter 16), without constructing anything. DrasiLib matches every input
against its producer and connection, every resource slot against the
resource bound to it, and every scope requirement against what the
configuration store, the resources and the host offer, as Chapter 5 matched
one edge. A refusal names the place in the definition, such as
`continuousModels.low-stock.stateStore`, and says what is missing there. The
same matching runs again at each start, when each component is built, and
when each connection binds.

`apply_desired_state` is the lower-level equivalent for a whole
`DesiredInstance`. This helper waits for a reconciliation pass:

<!-- illustration: apply-configuration -->
```rust
async fn apply_configuration(
    core: &DrasiLib,
    expected_revision: u64,
    request_id: &str,
    definition: &drasi_lib::definition::GraphDefinition,
) -> anyhow::Result<()> {
    core.apply_definition(
        definition,
        drasi_lib::management::ApplyOptions {
            request_id: Some(request_id.into()),
            expected_revision: Some(expected_revision),
            ..Default::default()
        },
    )
    .await?;
    let status = core.reconcile_desired_state().await?;
    ensure!(
        status.converged(),
        "accepted definition has not converged: {status:?}"
    );
    Ok(())
}
```

The caller should obtain a new request ID with
`new_configuration_request_id`, persist that ID with the intended request,
and use the current `desired_configuration().revision` as the expected
revision. Retry an uncertain submission with the same ID and identical content.
Use `configuration_receipt` to resolve the recorded outcome.

Every accepted request, through whichever call it arrives, is recorded as one
**configuration change**: the components, connections and resources it added,
updated and removed, the plan of each update, and its directives. The store
writes it to its journal in the same commit as the new revision, so each
revision has exactly one entry, and `configuration_changes(after_revision)`
returns the entries after a revision. A request that changes nothing keeps
its revision. The memory store keeps only the latest entries
([how many](../../../docs/reference/managed-configuration.md#the-configuration-change-journal)); the redb store
keeps all of them. To act on configuration changes inside the graph, add the
`drasi.source/configuration-changes` source. It reads the journal, keeps no copy
of the configuration, and publishes each change as one change set numbered
by its revision. A subscriber that takes a starting state begins with the
committed configuration, then follows each change after it:

```yaml
version: 1
sources:
  configuration:
    kind: drasi.source/configuration-changes
reactions:
  configuration-log:
    kind: drasi.reaction/log
    inputs: [configuration]
```

The interactive managed CLI simplifies the client side: it generates request
IDs but does not save them before submission. After an uncertain result, reopen
without a threshold override and inspect the accepted definition before issuing
another change. A service that must retry unattended should persist each request
ID and payload before submitting it, as this API-level example assumes.

A missing factory, busy socket, or unavailable database can leave a durable
accepted definition that has not converged. Preserve it while repairing the
dependency and reconciling. Register a new factory to satisfy a previously
unavailable implementation.

Reusing an ID with different content is an error. A revision mismatch protects
against overwriting a concurrent change. Generating a new request ID after a
lost response is not a substitute for resolving the first operation.

`receipt.durable` and `configuration_is_persistent` describe configuration
acceptance, not processing durability. `management_status` and
`status.converged()` describe reconciliation. Component readiness still has
its own boundary.

#### Restore without resubmitting a startup seed

On reconstruction, register the same required factories, supply the resource
resolver and store, and build with the same instance identity. The accepted
configuration is authoritative, including an intentionally empty one: the
builder seeds from a definition only when the store holds no configuration.

Failed definitions remain available for inspection and repair. Unsupported
configuration versions, unavailable secrets, and damaged encrypted records
fail explicitly; none should be interpreted as "no saved application."

All `DrasiLib` members use the configuration owner. Create definitions through
the creation APIs, rename through `rename_component_by_id` or `_by_name`,
and update assigned definitions through the configuration APIs.
The exposed graph control handle supports inspection and authorized lifecycle
operations, not bypassing configuration ownership with raw topology mutation.
Externally supplied resources remain under their declared lifetime; sharing
an `Arc` does not make it serializable.

Await instance shutdown before releasing the store or opening a replacement
owner. A cancelled storage waiter does not release an exclusive configuration
lease while its real operation is still running.

#### Prune data no component owns

Deleting a component erases what it holds (Chapter 7). Data can still be left
behind: a process can stop before an erasure finishes, and with predictable
component IDs on the memory store (Chapter 16) a changed component simply gets
a new ID. So at every start, once reconciliation has run, DrasiLib starts a
background task that lists the owners of the data in each persistent store the
configuration declares and erases the data of every owner the configuration no
longer has. Startup never waits for it.

Each persistent store keeps this instance's owner record: every component and
generated resource the instance has had there. Only an owner that the record
names and the configuration no longer has is an orphan, so another instance's
data in a shared store is never touched. Data that still owes work is kept and
reported at every start rather than erased: an admission journal with writes
its subscriber has not completed, and delivery progress with a delivery not
yet confirmed. Remove those deliberately with the `retire` directive
(Chapter 18). A store that cannot list what it holds is reported, and nothing
in it is pruned.

`DrasiLib::pruning_status` reports what the latest run found and did: what each
store could list, and each orphan with what happened to it.
`pruning_updates` follows the run as it advances. An owner leaves the record
only when nothing of it is left, so a run interrupted by a crash resumes at the
next start.

<a id="declare-shared-progress-and-composed-bootstrap-resources"></a>

#### Host profile: progress resources and graph bootstrap

This completes the basic managed Stockroom. The following **Host SDK/Server**
configuration extends it to the multi-input protocols of
[Chapter 11](#11-join-snapshots-to-live-input); the file-backed managed lesson
does not need it.

Each query's progress owner is a Checkpoint resource with a `sourceProgress`
entry for its query component,
`{"kind":"sourceProgress","component":<query>,"stateStore":<that query's state store resource>}`,
with that index resource as its only dependency. It contains an already
assigned component UUID, not a name selector, and declares the durability its
query's index resource declares. Bind it to the query's `source_progress`. A
source that keeps progress reads its own port view instead: the graph keeps it
from the progress of every query it serves, and the source's optional
`source_progress` binding names a `StateStore` resource that keeps the view
across a crash.
Eligible standalone continuous models and Handled reactions instead use their own
`input_progress` slot.

In Host SDK and Server definitions, bootstrap data travels over graph edges;
there is no bootstrap resource recipe. A provider is a node with the
`BootstrapProvider` role and one `snapshot` output. Every loaded source has a
`bootstrap` input and a `snapshot` output. A query has a `bootstrap` input and
a `snapshot` output, which serves its committed results to downstream queries.
For one query to initialize from inventory and an HTTP catalog, connect each
provider to its source's `bootstrap` input and each source's `snapshot` output
to the query's `bootstrap` input, beside the two data edges:

```text
inventory-bootstrap.snapshot -> inventory.bootstrap
catalog-bootstrap.snapshot   -> catalog.bootstrap
inventory.snapshot           -> low-stock.bootstrap
catalog.snapshot             -> low-stock.bootstrap
inventory.out                -> low-stock.in
catalog.out                  -> low-stock.in
```

The query sends one bootstrap request per edge, reading the edges in turn. Each
source relays the request to its provider and returns the records only to the
requesting query. A loaded source hands over exactly the watermarks its provider
reports. A paired database provider reports positions in its source's output,
so the query skips live changes its snapshot covers. A quiescent provider, such
as `drasi.bootstrap-provider/http`, reports none, so the catalog snapshot has no
cut; keep catalog changes quiet until the query has loaded. A durable provider
that is not paired with its source, one that reports watermarks or completion
state, lists the progress resource of every query it serves under its
`source_progress` dependency. A paired provider has no such dependency; it uses
the requesting query's owner from its source.

A query can instead use one local provider. Connect it directly to the query's
`bootstrap` input, or name it in a configured query's `bootstrapProvider` field;
that field references a provider component and is unrelated to an ordinary
source's own bootstrap provider setting. The query then never asks its inputs
for bootstrap data, and the inputs still need their data connections. A local
provider must be unpaired. A provider that serves a source's element namespace,
such as the HTTP snapshot, serves the single source its query reads, so for the
two-source query above its edge fails to bind; use one provider per source
instead.

In a graph definition, a component's `bootstrap` field names its provider and
its inputs' `initialState` chooses whether each input supplies starting state;
DrasiLib generates these edges and the progress resources from them. Code that
builds specifications itself uses the loaded factories' metadata and keeps
secret `ConfigurationValue` references.

<a id="declare-source-owned-database-initialization"></a>

#### Host profile: source-owned database initialization

A paired database source coordinates its own initialization. SQLite shows the
bindings; the PostgreSQL, MySQL and SQL Server paired factories follow the same
pattern with their own protocols. Configure a `drasi.source/sqlite-replay-transactions`
source with `coordinatedSnapshot: true`, and add one provider node from
`drasi.bootstrap-provider/sqlite-coordinated` with an empty configuration
(`{}`); the source owns the path, tables, keys and stream. A source with a
provider on its `bootstrap` input creates its library's coordinator from its own
port view; the coordinator serves each subscribing query with that query's own
progress owner. There is no coordinator resource or recipe to declare.

| Binding | Required relationship |
|---|---|
| Source `source_progress` | Optional: the `StateStore` resource that keeps the source's port view |
| Paired provider node | No progress dependency of its own; it serves each session with the requesting query's owner from its source |
| Provider `snapshot` -> source `bootstrap` | The one paired provider for this source |
| Source `snapshot` -> query `bootstrap` | One bootstrap edge per consuming query |

The provider node finds the coordinator of the source it is connected to and
serves each session with the requesting query's progress owner. The Host
compares owner identity, not names or paths. The graph refuses an unpaired
provider on a coordinated source, and a paired provider on any other source,
when the edge binds.

The source holds its live output only on its first start, when none of its
queries has saved progress or a completed bootstrap; later sessions do not
pause it. SQLite adds a rule of its own: its snapshot and live SQL workers share
one exclusive lease, and live writes are admitted only after every required
snapshot completes.

See the [Host coordination contract](../../../components/host-sdk/README.md#source-bootstrap-coordination),
the [paired SQLite factories](../../../components/bootstrap-providers/sqlite/README.md#source-paired-snapshots)
and the loaded factory metadata. These bindings serve Host SDK and Server
deployments; they are not Stockroom lessons or a general database-access API.

#### Keep configuration history intentional

Named snapshots support saving, loading, and restoring desired definitions.
Restoration submits a new configuration revision; it does **not** roll query
state or external effects back to the snapshot's date.

`list_configuration_snapshots(after, limit)` returns bounded pages.
`delete_configuration_snapshot(name, expected_revision)` protects against
deleting a different saved revision. Deleting a snapshot changes neither the
current application nor its processing state. There is no automatic age policy.

The redb store's default retains request receipts indefinitely. For bounded
history, `ConfigurationStoreOptions::receipt_batch_capacity` enables receipt
expiry by batch. Use store-generated request IDs, retain each one for retries,
and understand the boundary: generating an ID for a new batch can expire the
entire previous full batch, including unused IDs from it.

An expired receipt means the outcome is no longer retained, not that the
operation failed. A full batch rejects additional unused requests; an expired
or foreign ID cannot be reinterpreted as new work. Enabling this policy on an
existing store expires its older receipts and changes reopen requirements.
Choose it deliberately rather than treating it as harmless garbage collection.

#### Rotate configuration keys safely

`RedbConfigurationStore::rotate_key` rewrites live definitions, snapshots,
receipts, and policy metadata atomically. Provision and retain the replacement
key externally before starting. Close every configuration session first,
normally by awaiting all owning instances' shutdown.

If a commit is uncertain, the store fences writes. Keep both keys and reopen
to determine which one is active before proceeding. Cancelling the caller
does not detach the underlying storage operation.

Rotation can require substantial temporary disk space. It does not erase old
free pages, backups, or filesystem snapshots. Protect those copies separately;
key rotation is not secure erasure.

**Summary.** Saved configuration is accepted intent, not a claim that the runtime
is ready. DrasiLib checks a proposed configuration before it commits it, records
each accepted request as one journaled change, and prunes data no component owns
at each start. Revision checks and request receipts protect changes; factories and
resource resolvers make reconstruction possible. Configuration history and key
lifecycle remain explicit application responsibilities.

### 18. Change a running application

Stockroom needs a new alert destination while inventory continues to arrive.
Plan the change around component generations, dependency ownership, and
retained work rather than simply replacing an object in a map. At the end of
this chapter you will have added a webhook to a running Stockroom and know how
to change, restart and remove its components safely.

#### Add a new alert destination while running

Start the webhook receiver from Chapter 5, and build the HTTP reaction if
needed. Restore `inventory.json` to quantity 8 and `destination.json` to
`{"webhook": null}`. In your copied project:

```sh
cargo run --locked --features plugins -- live ../drasi-core/target/debug
```

Leave this process running. Set and save `destination.json`:

```json
{"webhook":"http://127.0.0.1:9082/reorders"}
```

After `Connected live webhook destination` appears, lower the product quantity
and save inventory. Both the original terminal view and the new webhook receive
the change. The webhook subscribed to `low-stock`'s output while it ran; the
source, the query, the view's own subscription and the process were not
restarted.

The implementation adds a stopped reaction, connects its input, and starts
that component. This order avoids reporting a usable destination before its
connection exists:

<!-- excerpt: stockroom/src/network.rs#live-webhook -->
```rust
pub(super) async fn add_webhook(
    core: &DrasiLib,
    directory: &Path,
    url: &str,
) -> anyhow::Result<()> {
    let factory = load_factory(directory, "drasi_reaction_http", "drasi.reaction/http")?;
    let query_id = core
        .component_by_name(&ComponentName::try_new("low-stock")?)?
        .id()
        .clone();
    let url = url.to_owned();
    let destination = url.clone();
    let receipt = core
        .create_components(move |ids| {
            let webhook_id = ids.allocate()?;
            let specification = factory
                .specification(
                    webhook_id.clone(),
                    serde_json::json!({
                        "outputs":{"low-stock":{"component":query_id,"port":"out"}},
                        "url":destination,
                        "timeoutMs":5000, "onPermanentFailure":"stall"
                    }),
                )
                .map_err(|source| GraphError::Validation {
                    component: webhook_id.clone(),
                    source,
                })?;
            Ok(ComponentBatch::builder()
                .component(ComponentName::try_new("webhook")?, specification, factory)
                .connect(
                    EdgeDefinition::new(endpoint(query_id, "out")?, endpoint(webhook_id, "in")?),
                    Box::new(BoundedPipeConfig { capacity: 8 }),
                )
                .build()?
                .auto_start(false))
        })
        .await?;
    let component =
        cli::accepted_component(core, &receipt, &ComponentName::try_new("webhook")?).await?;
    tokio::time::timeout(Duration::from_secs(10), component.start())
        .await
        .context("wait for webhook readiness")??;
    println!("Connected live webhook destination: {url}");
    Ok(())
}
```

The exercise adds one destination. Existing results are not replayed
automatically to it; make a new inventory edit after connection. Replacing or
removing a destination requires the explicit policies below rather than simply
changing or clearing its URL. In this runnable lesson, changing or clearing an
already-connected URL reports an error and exits with a nonzero status.
A malformed JSON save instead reports `Destination unchanged` and keeps the
current destination while you repair the file. Delivery failures follow the
rules from Chapter 5: while the destination is unreachable the webhook retries
and Stockroom prints `is retrying`, and a rejected change stops the
application.
This batch is accepted through the same configuration owner as the original
components. `ids.allocate()` assigns the new destination its own UUID; the
existing query is selected by name once and connected by its resolved ID.
The receipt can arrive before the graph publishes the new component.
`cli::accepted_component` checks reconciliation errors and waits for that
assigned ID in the public inspection stream before obtaining its handle.
Then `start` waits for activation. A successful receipt alone would be too early
to announce the new webhook as ready.

#### Exercise revisioned changes

Run `cargo test --locked --features management configuration_reopens`.
The test renames the source, closes and reopens the configuration store, and
verifies that both the new name and original UUID are restored. It then verifies
that a raw graph mutation is rejected and that a query-text update, applied
as a changed definition, is accepted at the next revision. Read this test in [managed.rs](stockroom/src/managed.rs).

Renaming is a metadata change: it neither reconstructs the component nor
touches its configuration. The query-text change is accepted and planned from
the query factory's fingerprints: the text is part of the query's state, so the
query is rebuilt from its sources.

#### Change a component's configuration

Changing a running component's configuration changes what its object does, so
Drasi first **assesses** the change and then **applies** it at a safe point.
Stockroom's managed alert reaction supports one such change: its `label`, the
text printed before each view.

Its factory's `declare` leaves the label out of both fingerprints, so a label
change is neither a state nor a runtime change, and the factory declares that a
running reaction takes changes in place:

<!-- excerpt: stockroom/src/managed.rs#plan-alert-update -->
```rust
fn declare(&self, context: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
    // `label` is a live setting, so it is in neither fingerprint. The
    // reaction keeps no state, so every other setting is a runtime one.
    let mut runtime = serde_json::to_value(context.configuration)?;
    if let Some(settings) = runtime.as_object_mut() {
        settings.remove("label");
    }
    Ok(alert_declaration().with_fingerprints(Fingerprints::of(
        1,
        &serde_json::Value::Null,
        &runtime,
    )))
}
fn live_update_modes(
    &self,
    _specification: &ComponentSpecification,
) -> Vec<ComponentUpdateMode> {
    vec![ComponentUpdateMode::InPlace]
}
```

`declare` only computes values; it must not perform I/O. Every other setting is
in the runtime fingerprint, so changing it rebuilds the reaction, keeping its
data. `live_update_modes` names the boundary a running reaction takes changes
at; the graph uses it when the object is running and cannot be asked.

The reaction assesses and applies a change through `ComponentManagement`,
which it returns from its `management()` and `management_mut()` methods. Its
`assess` answers when the graph can ask the object, while it is not running: it
takes a label change at a pause and refuses any other. The answer may only lower the boundary within the class the
fingerprints give; it never changes what happens to the data. The
`alert_plan_takes_only_label_changes_in_place` test checks both outcomes.

<!-- excerpt: stockroom/src/main.rs#apply-alert-update -->
```rust
fn alert_label(configuration: &BTreeMap<Arc<str>, serde_json::Value>) -> String {
    configuration
        .get("label")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("low-stock")
        .to_owned()
}

/// The live reaction takes a label change at a pause and no other change.
fn alert_assessment(
    current: &ComponentSpecification,
    proposed: &ComponentSpecification,
) -> Option<Assessment> {
    let without_label = |specification: &ComponentSpecification| {
        let mut configuration = specification.configuration.clone();
        configuration.remove("label");
        configuration
    };
    Some(if without_label(current) == without_label(proposed) {
        Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve)
    } else {
        Assessment::Unsupported {
            reason: "an alert takes only a label change while it runs".into(),
        }
    })
}

#[async_trait]
impl ComponentManagement for Alerts {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Ok(alert_assessment(current, proposed))
    }

    async fn apply(
        &mut self,
        _context: &ApplyContext,
        update: ComponentUpdateContext,
    ) -> std::result::Result<(), ApplyError> {
        self.label = alert_label(update.proposed.configuration());
        Ok(())
    }
}
```

`apply` reads the label exactly as the factory's `create` does, so the updated
object matches one constructed from the new definition. The test holds the
reaction's handle as `alerts`, exports the instance's definition, changes the
label and applies the result:

<!-- excerpt: stockroom/src/managed.rs#relabel-alerts -->
```rust
let saved = core.desired_configuration()?;
let mut definition = core.export_definition(ExportOptions::default()).await?;
definition
    .reactions
    .get_mut("alerts")
    .context("the exported definition omitted the alert reaction")?
    .config
    .get_or_insert_default()
    .insert("label".into(), serde_json::json!("reorder"));
let receipt = core
    .apply_definition(
        &definition,
        ApplyOptions {
            request_id: Some("relabel-alerts".into()),
            expected_revision: Some(saved.revision),
            ..Default::default()
        },
    )
    .await?
    .receipt;
```

The export names the reaction `alerts`, so the applied definition updates that
component rather than adding a new one. The test then calls
`reconcile_desired_state` until
`desired_configuration()?.pending_updates`, the list of accepted but unfinished
updates, is empty. Finally, it looks the reaction up again with `component_by_id`.
A `ComponentHandle` keeps the generation it was created for, so only a fresh
lookup shows whether the object was replaced.

**Try it.** Run
`cargo test --locked --features management alert_label_updates_in_place -- --nocapture`:

```text
Accepted revision 2: InPlace update with Preserve data.
The running reaction now reports label "reorder"; its generation is unchanged.
```

Then return `Vec::new()` from `live_update_modes` and run the test again.
Predict which check fails before you look. The update is still accepted, as
`Recreate update with Preserve data`: the running reaction cannot be asked, and
its kind now declares no boundary it takes changes at, so the graph replaces
the reaction with a new object. Its generation changes and the test reports
`an in-place update keeps the same object`. Restore `InPlace` afterwards.

An update moves through three steps:

1. **Assess.** When `apply_definition` (or `apply_desired_state`) receives a
   changed specification, the configuration owner checks it with the factory's
   `validate` and compares the fingerprints `declare` returns for it with the
   component's current ones. A state change recreates the component and
   rebuilds its state: it is rebootstrapped when the factory rebuilds state from
   a starting state the component takes, else reset. A runtime change recreates
   it keeping its data, unless the live object supports a restart; a change of
   neither may be taken at any boundary the live object supports. The live
   object answers through `ComponentManagement::assess`, or, while it runs,
   through its `live_assessor`; an object that cannot be asked takes the
   cheapest boundary in the factory's `live_update_modes`, which `apply` checks
   again. The answer may only lower the boundary within the class, and an
   unsupported answer keeps the recreation. A change that fails validation is
   rejected and leaves the accepted definition unchanged.
2. **Accept.** The new revision and the plan are recorded together, with a
   stable operation ID, in the configuration change the store journals with
   the revision (`receipt.updates()`). This happens before any hook runs,
   so an update interrupted by a crash is resumed under the same operation ID
   when the configuration is reopened.
3. **Apply.** The graph establishes the plan's boundary and performs it:

| Plan `mode` | Boundary | What runs | Same object? |
|---|---|---|---|
| `InPlace` | Pause | `pause`, `ComponentManagement::apply`, `resume` | Yes |
| `Restart` | Stop | `stop`, `ComponentManagement::apply`, `start` | Yes |
| `Recreate` | Replace | `stop`, `dispose` with `DisposeReason::Replacement`, then the factory's `create`, `initialize` and `start` | No: a new generation with the same ID |

Before calling `apply`, the graph asks the object to assess the change again.
If the object now needs a stronger boundary, the update is refused rather than
applied at the wrong point. `apply` returns `ApplyError::Refused` or
`ApplyError::Failed` when it left the object unchanged, so the update can be
retried. `ApplyError::Damaged` means that the object cannot continue: the graph
quarantines it and reports the component as failed, rather than replacing it
automatically. If the object is still running, its later stop, for example
during shutdown, uses `StopMode::Abort`.

When it applies an `InPlace` or `Restart` update, the graph asks the factory to
declare the new configuration and checks that the updated object reports the
same claims and description; a mismatch fails the update. The update keeps the component's
connections, so their edge checks are not repeated. Plan a change that alters
what the component guarantees as `Recreate`: the new object is described and
its edges are checked again. The HTTP reaction, for example, changes
`onPermanentFailure` only by replacement.

The plan's `data` field says what happens to the component's processing state,
and the fingerprints alone decide it; the live object never changes it:

| `data` | Planned for | What happens |
|---|---|---|
| `Preserve` | A runtime change, or a change of neither fingerprint | The component keeps its state |
| `Rebootstrap` | A state change, when the factory rebuilds state (`supports_state_reconstruction`) and the component takes a starting state, from a bootstrap provider or an input that gives one | The new object rebuilds its state from a consistent snapshot of its inputs, then follows their changes |
| `Reset` | Any other state change | The new object starts as a new component does |

A Reset of a factory that does not rebuild state itself disposes the old
object with `StateIntent::Erase`: it erases the component's own state, its
state store and any external state its plugin keeps. It keeps what the graph
holds for the component: its input positions, its output sequence and
incarnation, its source progress, and its admission journal with the state
committed with it. A Rebootstrap or Reset always uses `Recreate`. A change of
the stores a component is bound to is a state change, and so is a change of
the inputs of a component that rebuilds state from them.

Rebuilds cascade. When a change rebuilds a component's data, the same change
plans each subscriber that keeps state as `Recreate` with `Rebootstrap` (or
`Reset` when it takes no starting state), and each stateless subscriber that
takes a starting state as `Recreate` with `Preserve`, all the way downstream,
across isolation boundaries too. A subscriber that takes changes only, such as
a reaction writing to an external system, follows the rebuilt component from
the rebuild and receives no deletions for what the rebuild dropped, and
nothing resets such subscribers across the graph; give it a starting state when
it must stay exact.

#### Restart a component without replacing its definition

Use a handle for a stop/start of an existing component. Resolve the name once
so both operations address the same component even if its name changes:

<!-- illustration: restart-preview -->
```rust
let alerts = core.component_by_name(&ComponentName::try_new("alerts")?)?;
alerts.stop().await?;
alerts.start().await?;
```

This retains the initialized object and its ID; it does not update configuration
or delete owned state. A failure during stop must be resolved before restarting.
If another operation replaces the component, an old handle reports that it is
stale rather than controlling the replacement.

For `DrasiLib` topology changes, submit definitions through Chapter 17's
configuration APIs. `GraphControl::preview` / `reconcile` and
`ComponentAddition` are lower-level tools for a separately owned
`Graph`; they do not bypass the `DrasiLib` configuration owner.
A standalone preview is revision-bound and can also become stale when
observed lifecycle/resource state changes. Recompute it after `StalePreview`.
Selections can include exact members, dependencies, dependents, or the whole
graph. Keep new factories and resources as real `TopologyBindings`, not
just names.

#### State dependency policy

A relationship can require a prerequisite for creation, binding, or activation,
and can control failure propagation. For example:

<!-- illustration: relationship-policy -->
```rust
let policy = RelationshipPolicy {
    required_for_creation: true,
    activation: ActivationCoupling::RequiresRunning,
    propagate_failure: true,
    ..RelationshipPolicy::default()
};
let edge = EdgeDefinition::new(
    endpoint(component_id(758), "out")?,
    endpoint(component_id(757), "in")?,
);
batch = batch.relationship_policy(edge, policy);
```

This sets lifecycle policy on that data relationship; it does not connect a new
pipe. Keep the corresponding `.connect(...)` declaration. Defaults use independent
activation and no failure propagation. Binding is required, but creation need
not wait on the edge.
Subscriber replacement does not automatically opt into rebind, and survival
without the relationship must be explicitly permitted.

`fence_producer_on_failure` is useful when continuing production after a
required subscriber fails would violate the application boundary. These policies
affect lifecycle and ownership; they do not repair a failed business action.

Disjoint lifecycle work can progress while another component waits for cleanup.
Conflicting component/resource reservations still reject or wait according to
the operation's contract. Independent tasks are not permission for concurrent
mutable lifecycle calls on the same instance.

#### Choose removal semantics

| Policy | Intended result |
|---|---|
| Reject | Refuse a removal that breaks required relationships |
| Cascade | Include dependent components |
| Orphan | Keep only survivors whose policies permit the missing relationship |
| Drain | Require the supported outstanding work to reach its handling boundary |

No policy overrides unresolved persistent recovery obligations. A local empty
queue is insufficient drain evidence when a provider still retains replayable
or in-flight work.

To remove one source, query or reaction by ID, call
`DrasiLib::remove_component(id, ComponentRemoval { .. })`
([Chapter 7](#7-own-the-runtime-lifecycle)). It always uses Reject: a
component that others depend on stays until its dependents are removed. Give
the request an `expected_revision` and a `request_id`: a request based on
outdated configuration is rejected, and a retry returns the original receipt.

Changing query text changes the query's state fingerprint, so the change
rebuilds the query and, through the cascade, its stateful subscribers.
Replacing a database resource can affect more than the component directly
named in the request: every component bound to it gets a state change.
Preview such a change first and read the plans it lists.

#### Preserve recovery domains

A recovery domain is the set of owners whose saved progress, state,
and output must remain consistent. Source admission receipts, query outboxes,
subscriber cursors, scheduled work, and reaction completion can all constrain
retirement.

Normal retirement needs completed cleanup, proof that obligations are resolved,
and held exclusion against restarting or reusing the old owners while acceptance
is decided. A missing live handle is not evidence that disk state is empty.
Equal store paths are not evidence that two handles represent the same
domain.

#### Retire a managed durable path without discarding work

**Alternative managed durable deployment:** this procedure applies when the
capstone's processing owners have been represented as managed factories/resources.
The `--state` CLI itself does not expose a managed-retirement command.

Suppose an accepted definition contains a query, its output journal and an
alert reaction. The journal still owes output 7 to alerts. Removing the query's
Rust object is insufficient: the query outbox, journal cursor, delivery ledger,
query indexes, source-progress/bootstrap owners and their users may form
one protected recovery domain. Let the resource resolver determine that complete
domain from the real bindings; do not construct it by matching directory names.

| Step | Application action | Observable consequence |
|---|---|---|
| 1. Fix a finite boundary | Stop admitting new application input; account for scheduled work and all required source and reaction paths | “Final output 7” is meaningful only for this controlled workload |
| 2. Complete the outstanding work | Let alerts handle output 7, using the journal and delivery evidence as in Chapter 15 | Saved reorders and the completion ledger advance; an empty local queue alone proves nothing |
| 3. Stop the instance | Await `core.stop()` successfully; verify the applied topology agrees with the previously accepted definition | Protected transitions require stopped owners, not merely paused `next` calls |
| 4. Prepare the request | Read the current desired revision; save a new configuration request ID with the complete desired definition removing the domain and all required users | Retry will identify this exact request, not a newly invented replacement |
| 5. Submit | Call `apply_desired_state(expected_revision, request_id, desired)` | Management obtains graph freezes and storage, journal, delivery and bootstrap retirement guards internally and checks drained state |
| 6. Resolve acceptance | Read the receipt/authoritative desired state, using the same request ID after uncertainty | A thrown error alone is not proof of rejection |
| 7. Reconcile known acceptance | Reconcile the accepted definition and inspect outcomes before restarting any surviving application paths | Removed generations stay fenced; no hidden processing-data deletion occurs |

The application does **not** build a public “proof object.” The management
transition holds the real owners while it commits desired configuration and then
reloads authoritative store state. If the store shows the new definition, the
old paths stay retired. If it shows the old definition, they resume. If the
store cannot be read, or its state is uncertain, the transition stays held, and
the old paths neither resume nor retire. Do not restart old owners on an error:
resolve the same request and let management establish which definition is
authoritative.

If alerts still owes output 7, normal retirement rejects the pending domain.
Resume/retry only after confirmed rejection and completed transition cleanup;
finish the work rather than deleting the journal. If stop itself times out, retain
the owner and complete cleanup before attempting a protected transition.

For intentional abandonment, the separate authorization below requires durable
configuration, the exact old revision and complete removal of exactly named
domains. It is not an in-place reset or a shortcut around failed cleanup.

#### Authorize intentional abandonment separately

Query, bootstrap and delivery owners expose their own retirement boundaries.
A successfully stopped bootstrap provider must remain frozen; a reaction's
retirement proof must come from its own delivery ledger and completed
storage cleanup. Obtain replacement evidence from that existing owner.

For intentional abandonment, give the request removing the domains the one-time
`Directive::Retire` in its `ApplyOptions::directives`. It authorizes, at the
request's expected revision, abandoning the obligations of exactly the members
of every recovery domain the request changes; all of them must be absent from
the new definition. It needs a durable configuration store, and it is recorded
in the request's journaled change and receipt, never in the desired state, so
a retry of the same request carries it and a later request does not. It does
not reset, acknowledge, or delete stored processing data.

This authorization cannot excuse failed cleanup, missing owners, or
unhealthy transaction gates. Grant it only as a deliberate data-loss decision,
separate from startup error handling. Uncertain configuration acceptance retains retirement
ownership; only confirmed rejection permits resuming the old owners.

#### Escalate interruption without calling it recovery

`GraphControl::force_cancel_components` is explicit escalation for selected
components. It requires a complete registered resource domain and
separates interruption from cleanup in its report.

Successful cleanup does not prove rollback, delivery completion, or repair of
the interrupted generation. Reconstruct a fresh owner and resolve its stored
progress before retiring pending work or changing bindings. Unreported opaque
resource sharing cannot be made safe by selecting matching component names.

A process boundary can contain failures a task boundary cannot; it still does
not turn forced termination into successful drain.

#### Export useful definitions

`export_definition` writes the stored configuration as a graph definition in
normal form, ready to seed another instance or to edit and apply again
([Chapter 17](#describe-the-application-as-a-graph-definition)). It keeps
every structural field the author wrote, an authored `initialState: true`
included, and `ExportOptions::authored_ids()` also writes the `id`s the author
gave. Seeding an instance from an export and exporting it again gives the same
document.
`snapshot_configuration` and `snapshot_graph_configuration` expose
available configuration and reconstruction information. Use
`GraphConfigurationSnapshot::reconstructible_topology()` when an export must be
reconstructible, rather than merely descriptive. `GraphSnapshot::select` exports a
whole graph or subset, retaining explicit boundary relationships and resource
dependencies. Keep missing neighbors explicit at the subset boundary.

Available component configuration and resource recipes should be preserved.
Opaque external bindings remain explicitly unavailable. Preserve their
construction requirements and treat these exports as privileged data.

**Summary.** Live changes operate on revisions, generations, and real resource
owners. A configuration change is planned from its fingerprints before it runs,
applied at a pause, a stop, or by replacing the object, and a rebuild carries
on to the subscribers that depend on it. Preview before mutation, inspect every
outcome, and preserve retained obligations through replacement. Stop, force,
reset, and permanent retirement are different decisions.

### 19. Package and isolate extensions

Stockroom's components can remain Rust code linked into the application, be
packaged as dynamic plugin libraries, or run in independently hosted
instances. Choose the boundary for deployment and failure isolation, not
merely for code organization. This chapter loads plugin libraries, verifies
them, and runs components in separate processes; Part V writes plugins. At the
end of this chapter you will know how to load plugin libraries a host can
trust and how to run components in a separate process.

#### Load trusted code at the host

The plugin and live-webhook lessons use
[network.rs](stockroom/src/network.rs). Its loader opens a library from the
directory given on the command line and selects one factory by implementation
name and version:

<!-- excerpt: stockroom/src/network.rs#load-plugin-factory -->
```rust
fn load_factory(
    directory: &Path,
    package: &str,
    implementation: &str,
) -> anyhow::Result<Arc<drasi_host_sdk::plugins::PluginComponentFactory>> {
    let path = library(directory, package);
    let plugin = drasi_host_sdk::plugins::load(&path)
        .with_context(|| format!("load trusted library {}", path.display()))?;
    plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref() == implementation
                && factory.metadata().implementation.version.as_ref() == "1"
        })
        .cloned()
        .with_context(|| format!("library does not export {implementation} version 1"))
}
```

This excerpt requires the Host SDK dependency and the `library` path helper
in that file. `plugins::load` opens the library, installs the host's logger
in it, validates its metadata and ABI version, and returns a `PluginLibrary`
that lists its factories. The selected `PluginComponentFactory` creates validated
specifications that retain plugin provenance and exact configuration.

A plugin is trusted in-process code, not a sandbox: loading a library
runs its code with the application's privileges. `load_factory` trusts the
directory it is given and does not check the content of the file it loads.
Verify a library independently of its path before loading it. The instance
host's plugin allowlist can pin each library's SHA-256 digest
([instance-host configuration](../../../components/instance-host/README.md#configuration-and-persistent-identity)),
and the Host SDK's registry client can verify a cosign signature when it
downloads a plugin
([Verify a plugin before the host loads it](#verify-a-plugin-before-the-host-loads-it)).

Initialize the application's logging before loading any library. The host
installs its logger in each library as the library loads, with the maximum
log level in effect at that moment. Stockroom initializes logging before it
builds the application.

The host polls asynchronous plugin operations and owns cancellation.
Buffers and handles are released by their producing side; Rust futures,
trait objects, `Arc` values, and runtime internals do not cross the C boundary.
Use the SDK rather than designing ad hoc cross-library ownership.

An error that crosses the library boundary keeps its message behind an
`error <code>:` prefix, where `<code>` is the ABI status (3 for an
ordinary failure). The host restores a reaction's classification as a typed
`DeliveryFailure`, so a reaction's failures are retried, stalled or skipped
as described in [Handle delivery failures](#handle-delivery-failures).

Libraries stay loaded for the life of the process. There is no hot-unload
contract or general resource injection. A live update is planned from the
fingerprints the factory's `declare` returns; at a pause or stop boundary it
also needs the component's management, and a change the running object cannot
take recreates it. A panic inside a component operation damages
that object: stop and dispose still run, but only a replacement object
processes again. A panic in a worker unwinds only that task and does not damage
the object ([Keep background work owned](#keep-background-work-owned)). An
abort or memory fault in native code can terminate the process.

To select the loaded query implementation for DrasiLib's `Query` builder,
register its authoring factory explicitly:

<!-- illustration: query-plugin-host -->
```rust
async fn query_host(path: &std::path::Path) -> anyhow::Result<DrasiLib> {
    let plugin = drasi_host_sdk::plugins::load(path)?;
    let mut factories = FactoryRegistry::standard();
    plugin.register_factories(&mut factories)?;
    Ok(DrasiLib::builder()
        .with_component_factories(factories)
        .with_query_factory(plugin.query_factory()?)
        .build()
        .await?)
}
```

Registration makes the implementation available for saved recipes; selection
chooses the factory that builds `Query` declarations. Empty/source-only
instances need neither. An omitted or ambiguous query implementation is an
error, not a request to choose a hidden fallback.

#### Available integrations

Each component family is its own crate and library; build and load only
the libraries a graph uses. The
[component catalogue](../../../components/PLUGINS.md) lists
every crate and its build command. A crate's `plugin()` definition can also be
linked statically with `drasi_host_sdk::plugins::PluginLibrary::from_definition`,
which validates it like a loaded library. Choose a factory by its identity and
supported mode, not by package name alone.

The [plugin catalogue](../../../docs/reference/plugins.md) lists every source,
bootstrap provider, continuous model and reaction with its kinds and ports,
[what each completes and recovers](../../../docs/reference/plugins.md#completion-and-recovery)
and [the setup each database needs](../../../docs/reference/plugins.md#database-setup);
each kind's claims are in
[Capabilities](../../../docs/reference/capabilities.md#standard-kinds).

Every reaction accepts standard graph changes from any source, continuous model
or query bound to it, without a query projection, and refuses scheduling
controls and recovery frames
([reaction input contract](../../../components/reactions/REACTION-INPUT.md)).
Every reaction also
accepts `onPermanentFailure` (`stall` or `skip`), and its completion is
`Handled` or `Accepted` as defined in
[Chapter 4](#4-maintain-an-application-view).

A standalone snapshot carries no handover position, so it is gap-free only while
writers are quiet. Use a paired provider when initial data must hand over to
replayed live changes
([Chapter 23](#pair-a-provider-with-its-source)). Connect a standalone provider
node to a source's `bootstrap` input or to one query as its local provider, and
a paired one only to the source it pairs with
([Choose where a query's initial data comes from](#choose-where-a-querys-initial-data-comes-from)).

Stockroom writes to the SQLite source through its REST API in Part III. A
linked SQLite source also offers a Rust handle; a separately loaded one accepts
writes only through its REST API. `DrasiLib` provides no general SQL API. A running source that publishes its
data schema exposes it through `DrasiLib::get_source_schema_by_name` and
`graph_schema`.

#### Configure Drasi Server telemetry

Drasi Server, which hosts DrasiLib instances from a configuration file, sets
up telemetry for every instance it runs from one startup-only `telemetry`
section; an embedding application installs its own recorder and exporters
instead ([Chapter 8](#8-observe-and-diagnose-the-application)). The Server
[telemetry reference](https://github.com/drasi-project/drasi-server/blob/29ff787a28717bc760df9840d1f2264026a75263/docs/telemetry-configuration.md)
covers its settings, metric names and exporters.

#### Run components in a separate process

A graph definition can place components in a **child instance**: a normal
DrasiLib in its own process, which the parent starts and supervises. A
component names its **isolation group** with `isolation`; all components of
one group run in one child, and a component without the field runs in the
parent:

```yaml
version: 1
isolation:
  gpu: {description: Heavy calculation in its own process}
sources:
  input:
    kind: drasi.source/counter
    config: {count: 100000, intervalMs: 20}
continuousModels:
  arithmetic:
    kind: drasi.continuous-model/arithmetic
    isolation: gpu
    inputs: [input]
    config: {add: 10}
reactions:
  capture:
    kind: drasi.reaction/capture
    inputs: [arithmetic]
    config: {path: /absolute/results.jsonl}
```

The whole configuration stays in the one definition and the parent's store:

- The parent compiles the definition, assigns every name and ID, and records
  one configuration change for the whole graph. It runs its own share and
  sends each child the share for that child's components. A child keeps no
  configuration of its own.
- A connection between a component and a producer in another instance is
  generated: a bridge reaction beside the producer and a bridge source beside
  the subscriber. It is never written in the definition and never exported.
  The subscriber still starts from the producer's current contents and then
  follows its changes, as it would beside the producer.
- Moving a component into, out of, or between groups deletes it, erasing what
  it holds, and creates a new component with a new ID in the other instance.
- When a child process stops unexpectedly, its components are reported failed
  in the parent's status, and the parent starts the child again and sends its
  share.

Only a host that can run child instances accepts `isolation`; elsewhere a
definition that uses it is refused at that field. `drasi-instance-host` is that
host: a hosting library and executable whose manifest names the instance, its
private state directory, an explicit plugin allowlist, an optional
configuration store, its resources, a temporary directory for the generated
bridge sockets, and the instance's graph definition. Each allowlist entry is an
absolute library path, optionally pinned to a SHA-256 digest that the host
checks before loading the library. The state directory is owner-only and
process-exclusively locked, and its stable identity survives process
generations. The host verifies child identity, generation, and readiness; a
PID or open listener is not readiness.

The data graph and the supervision tree are different relationships. This is
not a remote `transform` call or a cross-process Rust resource handle: each
instance owns its graph, storage and cleanup. Use distinct instance IDs and
storage namespaces even when several instances run in one process. A
multi-threaded runtime shares execution resources; a separate process supplies
a different failure boundary. Neither choice creates cross-instance
transactions.

#### Select a bridge boundary

Generated bridges are volatile local links: what is in flight when a process
stops is lost, and a subscriber that starts again starts from its producer's
current contents. A connection across an isolation boundary whose pipe asks
for durable delivery is refused. To connect instances that are hosted
separately, declare the bridge components yourself: `drasi.reaction/bridge`
on the sending side and `drasi.source/bridge` on the receiving side support
bounded local IPC and authenticated network transport.

| Profile | Successful delivery proves |
|---|---|
| Volatile | Acceptance into the bounded receiving queue |
| Durable | Receiver journal admission and its retry receipt committed at the selected failure scope |

Durable bridge handling is complete **at receiver admission**, not at completion
of the receiving query, subgraph, or external effect. The sender retains its
mapping and upstream obligation until that receipt is resolved and saved.
Timeout, disconnect, and a lost response leave uncertainty rather than proving
rejection.

Both peers must agree on link/endpoint identities, streams, schemas, limits,
and namespace policy. The link carries one graph-change format, used for source,
continuous model and query data alike, plus complete source transactions. A query's
result nodes cross as ordinary nodes. Arbitrary plugin schemas, scheduled
signals (event-local controls), and query snapshot/progress recovery frames are
not portable bridge input.

The namespace allowlist names the element namespaces permitted to cross. A query
publishes in a derived dataset namespace (`drasi.output/<hash>`), not under its
query ID, so list each exported output's exact namespace next to the physical
source prefixes; the bridge infers no broader permission from query metadata. An
entry ending in `/` is a prefix; any other entry is one exact namespace. The
bridge does not automatically rename colliding source IDs. Mutual TLS
authenticates the configured peer, but does not establish global transaction
ownership or a completed business action.

Keep transaction containers and shared-storage groups inside one instance.
Never open another process's RocksDB directory to imitate a shared transaction.

#### Stop a composition at explicit cuts

For bidirectional data, stop order matters. Quiesce the complete upstream path
and outgoing bridge, seal its receiver admission boundary, stop the owned child,
and keep return ingress alive until the child finishes returning data.
Then drain the sealed receiving boundary and quiesce its subscribers.

The instance host's `stopStages` expresses those cuts. It retains unresolved
operations and child handles until exit/cleanup is established. A local
`DrasiLib::stop` alone is not proof that the entire composition drained.
An unresponsive remote peer cannot be assumed stopped.

Owned-local hosting supports Linux and macOS. It is not a Windows host or
a remote-machine provisioner. Process supervision and watchdogs are not
hard kernel resource isolation or a security sandbox. Force is explicit
whole-owned-instance termination; it may complete process cleanup while
leaving prior commit/effect outcomes unknown.

The [instance-host guide](../../../components/instance-host/README.md) and
[bridge guide](../../../components/bridge-common/README.md)
provide manifest fields, resource recipes, and exact cut protocols.

#### Exercise the process boundary

The instance host's process tests run the definition above. From the
`drasi-core` root on Linux or macOS:

```sh
cargo build --locked --lib -p drasi-source-counter -p drasi-continuous-arithmetic -p drasi-reaction-capture --features dynamic-plugin
DRASI_PLUGIN_DIR="$PWD/target/debug" cargo test --locked -p drasi-instance-host --test processes data_crosses_isolation_boundaries_and_follows_changes_moves_and_crashes -- --exact --test-threads=1
```

If you set `CARGO_TARGET_DIR`, point `DRASI_PLUGIN_DIR` at its `debug`
directory instead. The tests create their state directories under the
checkout; when its path is long, set `DRASI_INSTANCE_HOST_TEST_ROOT` to a
short directory so that the control socket's path stays within 100 bytes.
The test starts the host with counter records in the parent, the arithmetic
continuous model in the `gpu` group's child, and a capture reaction in the parent,
and checks that every captured value is 10 more than its input. It then
changes the continuous model inside the group, moves it out of the group and into
another, and kills the child, checking after each step that the data keeps
flowing.

Read the definition and each step in
[the process test](../../../components/instance-host/tests/processes.rs).
This fixture is an executable isolation example; Stockroom's CLI does not have
a hidden multi-process mode.

**Summary.** A host loads only libraries it trusts, verified independently of
their path; the Host SDK checks each library's metadata and ABI version and
keeps every component's contract across the library boundary. Normal DrasiLib
instances and bridges keep contracts across a process boundary, and a child
instance gives a separate failure boundary, not a sandbox. Neither packaging
nor isolation creates stronger delivery guarantees on its own. The final
application must still identify who owns every unfinished action.

## Part V - Extend drasi-lib with plugins

Every plugin Stockroom has used so far was written by someone else. In this
part Stockroom writes its own: a source that reads a warehouse's stock file, a
reaction that sends reorders to a supplier, a continuous model that ranks
them, a bootstrap provider that serves the stock file's current products, a
service that reports on the reorders, and a secret store that holds the
database password. All of them live in the starter's
[src/extensions](stockroom/src/extensions/mod.rs) module, built with the plugin
SDK alone, and Stockroom loads them through the Host SDK exactly as it loads the
PostgreSQL and HTTP plugins of Chapter 9. Each chapter ends with the standard
that a production plugin of its type meets, and the last chapter tests,
packages, signs and publishes a plugin.

### 20. Write a source plugin

At the end of this chapter Stockroom's own source, `stockroom.source/warehouse-feed`,
replaces the database of Chapter 9: it polls `inventory.json` and publishes
each product that changed. You will know the parts every plugin has (a factory,
a configuration schema, a declaration, a lifecycle) and what a source adds.

#### Run the warehouse feed

[feed.yaml](stockroom/feed.yaml) is Chapter 9's definition with a different
source:

```yaml
# Stockroom's own warehouse feed replaces the database source.
version: 1
sources:
  inventory:
    kind: stockroom.source/warehouse-feed
    config:
      path: inventory.json
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    inputs: [inventory]
    config:
      query: >-
        MATCH (p:Product) WHERE p.quantity < p.minimum
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  webhook:
    kind: drasi.reaction/http
    inputs: [low-stock]
    config:
      url: http://127.0.0.1:9082/reorders
      timeoutMs: 5000
      onPermanentFailure: stall
```

With the webhook receiver running and the original inventory at quantity 8,
run:

```sh
cargo run --locked --features plugins -- definition feed.yaml
```

Lower the quantity in `inventory.json` to 3 and save. The receiver prints the
query's `ADD`; restocking prints its `DELETE`. Nothing in the definition says
that the source is Stockroom's own: DrasiLib treats a kind the same whoever
wrote its factory.

#### Author dynamic plugin components

A **plugin** is a library of components built with the plugin SDK. The
**host** is the application that loads the library through the Host SDK and
runs its components in a graph. Use these libraries for distinct purposes:

| Library | Responsibility |
|---|---|
| `drasi-lib` | Own the in-process graph, resources, and runtime lifecycle |
| `drasi-contracts` | Share envelope, schema, codec, and service messages |
| `drasi-core-types` | Share graph and result values without the evaluator |
| `drasi-plugin-sdk` | Implement components and their factories, and export them |
| `drasi-host-sdk` | Verify and load plugin libraries, and connect their operations to graph-owned interfaces |

A plugin takes its data types from the contracts and core types rather than
from `drasi-lib`. The host's graph schedules all of its processing; a plugin
never runs a second executor. Each component implements `PluginComponent` and
the trait for its role:

| Role | Trait | Required processing methods |
|---|---|---|
| Source | `PluginSource` | `next`, which returns `None` only when the source is exhausted |
| Continuous model | `PluginContinuousModel` | `transform`, from one input envelope to zero or more output envelopes |
| Reaction | `PluginReaction` | `completion`, which returns `Handled` or `Accepted` ([Chapter 4](#4-maintain-an-application-view)), and `handle` |
| Service | `PluginService` | `run` |

A reaction whose deliveries the host's `DeliveryRunner` records implements
`PluginDeliveryReaction` in place of `PluginReaction`, or
`PluginTransactionalDeliveryReaction` to complete each operation in the host's
transaction
([Chapter 13](#13-complete-business-work)). A continuous model that joins the host's
transaction implements `TransactionalComponent`
([Chapter 14](#14-preserve-transactions)). Bootstrap providers have their own
factory trait ([Chapter 23](#23-write-a-bootstrap-provider-plugin)), and
[Chapter 24](#24-write-services-and-providers) writes a service.

A component has the same six lifecycle hooks as the in-process
components of [Chapter 7](#follow-an-object-from-creation-to-disposal), called
in the same order and with the same meaning. The plugin SDK differs in these
places:

| In-process component (`drasi-lib`) | Plugin (`drasi-plugin-sdk`) |
|---|---|
| Hooks return `anyhow::Result<()>` | Hooks return `LifecycleResult`. Classify a failure with `LifecycleError::retryable`, `terminal`, `unsupported` or `cancelled`; a plain `anyhow::Error` is classified as in-process hooks classify it |
| `start(&StartContext)` | `start(&mut StartContext)`. The context carries activation credentials when the factory declares them, and `activation_scope()` creates an owner for the activation's workers |
| `passive_component_lifecycle!()`, whose hooks all succeed | `passive_lifecycle!()`, whose hooks all succeed |
| Deleting the component reaches `dispose` as `StateIntent::Erase`; a component that owns nothing completes it as a no-op | The host requests `StateIntent::Erase` on every deletion and erases what it keeps for the component; `Capabilities::erases_owned_state` declares that the plugin also owns external state it erases |
| `configuration()` can report that the configuration is unavailable | `configuration()` is required; the host validates its result against the factory's schema |
| `claims()` and `description()` declare the component's guarantees, and a factory's `declare` must declare the same | The factory's `declare` alone declares them; the host uses its answer as the component's claims and description |
| `ComponentManagement` with `assess` and `apply` | `PluginManagement`, returned from `PluginComponent::management()` and declared with `Capabilities::management` and the supported `Capabilities::update_modes` |
| Factory `declare` returns the `Fingerprints` updates are planned from | The SDK computes the fingerprints from the schema's `Field::change` marks; `PluginManagement::assess` may lower the boundary within the class |

#### Implement the factory

A factory implements the SDK's `Factory` trait. Its methods perform no
I/O, start no work and read no mutable external state; `create` only builds the
object:

| Method | Required | Returns |
|---|---|---|
| `metadata()` | Yes | `FactoryMetadata`: implementation name and version, role, configuration version and schema, ports and their schemas, a reaction's completion, `Capabilities`, and the kind's capability lists |
| `configuration()` | Yes | The configuration `Schema`: every field with its type, description, default and allowed values |
| `declare(&DeclareRequest)` | Yes | The instance's `InstanceDeclaration` for one configuration and the claims of its bound resources |
| `create(&CreateRequest, ControlSender, ServiceBindings)` | Yes | The inactive component, as a `CreatedComponent` |
| `activation_credentials()` | When the factory declares activation credentials | The endpoint the host acquires credentials for |
| `bootstrap_coordination()` | When the factory declares bootstrap coordination | The coordinator that opens the source's paired bootstrap providers |

`declare` returns the instance's **declaration**: the capabilities it provides
and requires at its sites, including what it requires of its bound resources,
and its relational facts
([Declare what a component guarantees](#declare-what-a-component-guarantees)).
It must be pure: no construction, resources or I/O. Every claim must lie within
the lists `FactoryMetadata::with_kind_capabilities` publishes for the kind; the
SDK checks the lists when the library loads and each declaration when it is
made. The SDK also computes the instance's configuration fingerprints from the
schema's `Field::change` marks. The host passes the answer to the graph
unchanged and never interprets the plugin's configuration. `DeclareRequest` has
helpers for common cases, such as `volatile_continuous_model()`,
`unkeyed_reaction(policy)` and `delivery_reaction(guarantee, policy)`, and
`wire::kind_lists` has the matching lists.

Describe the configuration once. A `config::Schema`, built from
`config::Field`s, supplies both `configuration()` and the schema that
`FactoryMetadata` publishes. Reuse the typed
configuration's default functions and limit constants instead of repeating
them. Plugins share one convention:

- Keys are lowerCamelCase at every level, and every configuration type rejects
  unknown fields.
- Each published default equals the parser's default.
- Secrets are top-level fields marked with `Field::secret()`, because the
  host resolves secret references only at the top level. Descriptions and
  defaults never contain a secret value.
- A reaction publishes its permanent-failure policy with
  `Field::on_permanent_failure()`
  ([Handle delivery failures](#handle-delivery-failures)).

The schema checks field types and published limits; the constructor still
validates relationships between fields and resources. Each component returns
the configuration it runs with from `PluginComponent::configuration()`. The host
validates it at construction and uses it to plan updates and to reconstruct the
component, so it must not be a second copy that can drift.

Updates are planned from the fingerprints, so a factory has no planner. Mark
each field with `Field::change`: `live` for a setting the running object takes,
`runtime` for one the object must be built again for but that leaves its state
valid, and no mark for one its state depends on. A component that takes changes
while it runs declares `Capabilities::management` and the boundaries it takes
them at in `Capabilities::update_modes` (`InPlace`, `Restart`), and returns
`PluginManagement`, whose `assess` may only lower the boundary within the
change's class
([Change a component's configuration](#change-a-components-configuration)).

#### Write the feed's configuration and factory

The feed publishes its configuration schema and parses the same fields into a
typed configuration ([feed.rs](stockroom/src/extensions/feed.rs)):

<!-- excerpt: stockroom/src/extensions/feed.rs#feed-configuration -->
```rust
fn poll_interval_ms() -> u64 {
    500
}

/// The published configuration schema. Unmarked fields are state settings:
/// changing one changes the data the source emits. `pollIntervalMs` is a
/// runtime setting: the source reads it only when it is built.
fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::{definition::DerivedSetting, ChangeClass::Runtime};
    Schema::new([
        Field::new("stream", String, true, "The stream of the `out` port.")
            .derived(DerivedSetting::Stream),
        Field::new(
            "path",
            String,
            true,
            "The warehouse's stock file: a JSON array of products.",
        ),
        Field::new(
            "warehouse",
            String,
            false,
            "Publish only this warehouse's products.",
        )
        .default_description("Every warehouse."),
        Field::new(
            "pollIntervalMs",
            Integer,
            false,
            "How often the file is read, in milliseconds.",
        )
        .default(poll_interval_ms())
        .minimum(50)
        .change(Runtime),
    ])
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    stream: StreamId,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    warehouse: Option<String>,
    #[serde(default = "poll_interval_ms")]
    poll_interval_ms: u64,
}

impl Configuration {
    /// Parses a configuration and applies the rules the schema cannot express.
    fn parse(value: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        ConfigurationRefusal::ensure(
            configuration.warehouse.as_deref() != Some(""),
            "warehouse",
            "warehouse must not be empty; leave it out for every warehouse",
        )?;
        Ok(configuration)
    }
}
```

Each field states its type, whether it is required, its description and its
default, and the schema and the parser share the default function. Three kinds
of setting appear:

- `stream` is a **derived setting**, one the graph fills in. The feed needs
  the stream of its `out` port on every envelope it publishes, but the graph
  already knows it, so `.derived(DerivedSetting::Stream)` makes DrasiLib
  supply it and refuse a definition that writes it. `feed.yaml` never names it.
- `path` and `warehouse` are unmarked, so they are state settings: the changes
  the feed publishes depend on them. The SDK computes the component's
  fingerprints from these marks, and a changed state setting makes the
  component a new one.
- `pollIntervalMs` is marked `runtime`: the feed must be built again to take a
  new value, but nothing it published becomes wrong.

`Configuration::parse` adds the rules the schema cannot express and refuses a
value with `ConfigurationRefusal::ensure`, naming the setting. The factory
uses it in both `declare` and `create`:

<!-- excerpt: stockroom/src/extensions/feed.rs#feed-factory -->
```rust
pub(crate) struct WarehouseFeedFactory;

impl Factory for WarehouseFeedFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(WAREHOUSE_FEED, &schema())
            // Each Product node is keyed by this component's ID and the SKU.
            .with_record_namespace(RecordNamespace::ComponentId)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// The feed numbers its changes again in every process and keeps no
    /// state, so it claims nothing.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Configuration::parse(request.request.configuration.clone())?;
        Ok(request.declaration())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let feed = WarehouseFeed {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
            products: BTreeMap::new(),
            sequence: 0,
            running: false,
        };
        Ok(Component::Source(Box::new(feed)).into())
    }
}
```

`FactoryMetadata::source` declares a source with one graph-change output, `out`,
and version 1 of the implementation and its configuration.
`with_record_namespace(RecordNamespace::ComponentId)` states that the records
on `out` carry the feed's component ID as their namespace, as the PostgreSQL
and HTTP sources' records do (see [Publish changes from `next`](#publish-changes-from-next)).
The feed keeps no
state and owns nothing outside the graph, so `declare` returns
`request.declaration()`, which claims nothing. Because `declare` parses the
configuration, a bad value is refused when the definition is compiled, before
anything is stored or started.

**Try it.** Add `warehouse: ""` under the feed's `config` in `feed.yaml` and
run the lesson again. Stockroom exits before it starts anything, with an error
that names `sources.inventory.config.warehouse` and gives the feed's message,
`warehouse must not be empty; leave it out for every warehouse`. Remove the line
afterwards, or set it to `west`.

#### Publish changes from `next`

A source's processing method is `next`. The graph calls it whenever it is ready
for more output, and the source returns the next envelope, or `None` when it
has nothing more to publish ever:

<!-- excerpt: stockroom/src/extensions/feed.rs#feed-next -->
```rust
#[async_trait]
impl PluginSource for WarehouseFeed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        anyhow::ensure!(self.running, "the warehouse feed is not running");
        loop {
            let changes = self.read_changes().await?;
            if !changes.is_empty() {
                self.sequence += 1;
                let envelope = GraphChangeCodec::encode_changes(
                    &changes,
                    self.configuration.stream.clone(),
                    self.sequence,
                    None,
                )?;
                return Ok(Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope,
                }));
            }
            let interval = Duration::from_millis(self.configuration.poll_interval_ms);
            tokio::time::sleep(interval).await;
        }
    }
}
```

`read_changes` reads the file and compares it with the products the feed last
published: a new SKU becomes an `Insert`, a changed one a `Replace`, and a
missing one a `Delete`. The file holds each product's full row, so a changed
product replaces the old image, as in
[Chapter 2](#distinguish-inserts-patches-and-deletions). Each element's
reference is the feed's component ID and the SKU. The component ID is the
feed's stable identity: renaming the feed does not change it, and a
definition gives the same component the same ID in every run, so the same
product always has the same identity. Each change's effective time is the
Unix epoch milliseconds of the read that found it, as for the file source in
[Chapter 2](#supply-meaningful-time). A feed that starts again therefore
publishes changes newer than any a persistent query has saved, and the query
applies them. A file that cannot be read or parsed publishes nothing and
leaves the feed's products as they were. `GraphChangeCodec::encode_changes` encodes the batch with the feed's
stream and a sequence number that grows by one with each envelope; the graph
adds the output's incarnation, so a feed that starts again numbers above
everything it sent before.

**Try it.** While the lesson runs, save `inventory.json` with a syntax error,
for example by deleting its last `]`. The receiver prints nothing. Restore the
file with quantity 3 and save again: the receiver prints the `ADD`.

#### Implement the lifecycle and erasure

The feed's hooks are short, because the graph pulls its output and it runs no
work of its own:

<!-- excerpt: stockroom/src/extensions/feed.rs#feed-lifecycle -->
```rust
#[async_trait]
impl PluginComponent for WarehouseFeed {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize);

    async fn start(&mut self, _context: &mut StartContext) -> LifecycleResult {
        self.running = true;
        Ok(())
    }

    // The host pulls `next`; the feed runs no work of its own to pause.
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }

    // The feed owns nothing outside the graph, so an erasing dispose has
    // nothing to remove.
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}
```

`passive_lifecycle!` implements the named hooks as immediate successes. The
graph pulls the feed's output, so a paused feed is not asked for more and
`pause` and `resume` have nothing to do; a source with its own workers gates
them instead
([Keep background work owned](#keep-background-work-owned)).

`dispose` is where a component removes what it owns. The graph asks for
`StateIntent::Erase` when the component is removed, or reset by an update;
every other disposal preserves
([Chapter 7's table](#follow-an-object-from-creation-to-disposal) lists each
request). A component that owns state outside the graph, such as the
PostgreSQL source's replication slots, declares `Capabilities::erases_owned_state`
and removes that state in `dispose`, idempotently, because a failed erase is
retried. The feed owns nothing, so it declares nothing and its `dispose`
succeeds at once.

#### Register and load the plugin

All of Stockroom's factories form one plugin
([mod.rs](stockroom/src/extensions/mod.rs)):

<!-- excerpt: stockroom/src/extensions/mod.rs#plugin-definition -->
```rust
/// The plugin's definition: its identity, its factories, the record schemas
/// they use, its bootstrap provider, its secret store and its identity
/// provider.
pub(crate) fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    use std::sync::Arc;
    let factories: Vec<Arc<dyn drasi_plugin_sdk::Factory>> = vec![
        Arc::new(WarehouseFeedFactory),
        Arc::new(ReorderNotifierFactory),
        Arc::new(ReorderPriorityFactory),
        Arc::new(StoredPriorityFactory),
        Arc::new(ReorderSummaryFactory),
        Arc::new(ReorderListFactory),
        #[cfg(feature = "persistence")]
        Arc::new(tracked::TrackedNotifierFactory),
    ];
    drasi_plugin_sdk::PluginDefinition::new_with_bootstrap(
        "stockroom-plugins",
        env!("CARGO_PKG_VERSION"),
        factories,
        vec![Arc::new(WarehouseSnapshotFactory)],
        vec![drasi_plugin_sdk::contracts::GraphChangeCodec::schema()],
    )?
    .with_providers(vec![
        drasi_plugin_sdk::ProviderFactory::SecretStore(Arc::new(SecretsFileFactory)),
        drasi_plugin_sdk::ProviderFactory::IdentityProvider(Arc::new(
            identity::WarehouseIdentityFactory,
        )),
    ])
}
```

`PluginDefinition::new_with_bootstrap` takes the plugin's ID and version, its
component factories, its bootstrap provider factories and the record schemas
they use, and checks every factory's metadata against its schema and declared
services; `with_providers` adds provider factories. A plugin with component
factories only uses `PluginDefinition::new(id, version, factories, schemas)`.
The bootstrap provider, the service and the secret store are the subjects of
Chapters 23 and 24, and the tracked notifier, built with the `persistence`
feature, of an Alternative in Chapter 21. Stockroom registers the plugin beside
the integrations of Chapter 9:

<!-- excerpt: stockroom/src/connect.rs#register-stockroom-plugin -->
```rust
/// Every factory a Stockroom definition can name.
fn factories(stockroom: &PluginLibrary) -> anyhow::Result<FactoryRegistry> {
    let mut factories = FactoryRegistry::standard();
    crate::query_plugin()?.register_factories(&mut factories)?;
    register_integrations(&mut factories)?;
    stockroom.register_factories(&mut factories)?;
    Ok(factories)
}
```

`stockroom` is the plugin as the Host SDK holds it, a `PluginLibrary`.
Stockroom's `stockroom_plugin` builds it from the linked definition with
`PluginLibrary::from_definition(crate::extensions::plugin()?)`, which takes the
plugin through the Host SDK's loading checks, the same ones a library file
passes, without building a separate library.
[Chapter 25](#export-and-version-the-library) packages the same plugin as a
library and loads it instead.

#### Declare host services

A component never takes ownership of the graph's storage or progress;
it receives capabilities from the host instead. Its factory declares the
**host services** its components are constructed with once, in
`Capabilities::services` (a `HostServices` value). In a graph, the host binds
the declared services from the component's resource dependencies and passes
them together to `create` in `ServiceBindings`:

| `HostServices` field | Role | The component receives | Binding |
|---|---|---|---|
| `source_progress` | Source | `HostSourceProgress`, a read-only view of the source's port view: the oldest position its running subscribers saved, and its reserved change numbers. The optional binding names the `StateStore` resource that keeps it | Optional |
| `source_admission` | Source with one output | `HostAdmission`, which admits input into the host's QoS channel | Optional |
| `output_snapshot_reads` | Reaction or continuous model | `HostOutputSnapshots`, committed snapshots of allow-listed outputs | Optional |
| `delivery_reaction` | `Handled` reaction | Delivery through the host's `DeliveryRunner`, which records each completed operation | Required |
| `reaction_batching` | Reaction | Batches of inputs that the host collects, through `PluginReaction::handle_batch` | — |
| `component_state` | Source or reaction | Durable component-scoped key/value state, `ServiceBindings::state` | — |
| `bootstrap_coordination` | Source | A coordinator for its paired bootstrap providers, from `Factory::bootstrap_coordination` | — |
| `activation_credentials` | Any | Credentials from an identity resource on each start and on an erasing dispose ([Supply credentials to a component](#supply-credentials-to-a-component)) | Optional |
| `credentials` | Any | `CredentialService`, which requests credentials from an identity resource with a bounded context during an activation | Optional |

A continuous model that uses the host's indexed processing declares
`Capabilities::indexed_processing` and always receives
`ServiceBindings::processing`. The SDK refuses a binding that the factory does
not declare and a construction that lacks a required one.

Each fact has one owner, so the host refuses to load a library whose services
name two owners of the same fact, such as admission together with a progress
service. A declared service never widens what the component guarantees:

- A source with a bound admission channel publishes only through it; the host
  does not call `next`.
- A progress reader does not by itself mean that the source retains its input
  for replay. A source declares its retention separately.
- A transaction participant has no commit operation, workers or external
  effects.
- A delivery reaction's local completion record cannot make a remote effect atomic.

Other optional behavior, such as transaction participation, retained output,
output readers and instance management, is declared with `Capabilities` flags,
and a component returns the matching handler exactly when its factory declares
the flag. The
[plugin SDK guide](../../../components/plugin-sdk/README.md#host-services)
describes each service, flag and refused combination.

#### Keep background work owned

The graph already owns component processing tasks. Add auxiliary workers only
when a component needs them, such as a listener or a blocking I/O operation
with its own lifetime.

**Plugin code:** use the worker helpers the plugin SDK carries from
`drasi-contracts` (`drasi_plugin_sdk::contracts::runtime::workers`), not a
dependency on the embedding runtime. They acquire a vacant owner slot before
spawning work:

<!-- illustration: owned-worker -->
```rust
async fn start_owned(
    slot: &tokio::sync::RwLock<Option<tokio::task::JoinHandle<()>>>,
    stop: tokio::sync::oneshot::Receiver<()>,
) -> anyhow::Result<()> {
    drasi_plugin_sdk::contracts::runtime::workers::spawn_owned_component_worker(slot, async move {
        // Ends when the owner sends the stop signal or drops its sender.
        let _ = stop.await;
    })
    .await?;
    Ok(())
}
```

This example requires `drasi-plugin-sdk` and Tokio. The starter's
development dependencies compile-check this plugin fragment; its
application code need not acquire another runtime. Its owner must signal the
worker and await a join. `spawn_owned_component_worker` keeps the component's
log label in the task ([Set up logging](#set-up-logging));
`spawn_owned_scoped_worker` keeps the initiating trace context instead, for
short-lived work. `spawn_owned_component_blocking_worker` and
`spawn_owned_scoped_blocking_worker` apply the same ownership-before-spawn rule
to blocking work, and `own_component_worker` registers a worker in a slot the
component reaches through `&mut self`. Components linked into your application
use the same helpers from `drasi_lib::workers`.

`join_owned_worker` requests abort on timeout but retains the handle until the
worker exits. `join_owned_worker_gracefully` retains it without aborting, which
is appropriate when the worker owns submitted effects or connections that
must drain. Neither permits replacing an unfinished handle.

Keep handles in their owner slots until an awaited join completes. If that
wait is cancelled, the owner can finish cleanup later. Serialize
restart with cleanup, including after a timeout or cancellation.

In a plugin, a worker that these helpers register from inside a component
operation, such as `start` or `handle`, reports a panic to its component as
soon as it happens: the component fails with a retryable processing failure,
and Retry, or Stop then Start, begins a fresh activation. A panic in a worker
started by a plain `tokio::spawn` is seen only when the worker is joined.

For workers that live exactly as long as one activation, the plugin SDK's
`ActivationScope` (in `drasi_plugin_sdk::lifecycle`) does this
bookkeeping. Create it in `start` with `context.activation_scope()`, keep it in
the component, and spawn each worker through its `spawn` method:

- Each worker that reads, admits or emits on its own takes a `PauseGate` from
  `gate()` and calls `wait_running().await` wherever it holds no open unit of
  work. The call returns `false` once the activation stops, and the worker then
  exits. `PauseGate` is defined in `drasi_contracts::pause`; the
  SDK's `lifecycle` module re-exports it.
- A path that admits work without being a worker, such as a request handler,
  watches `pause_requests()` and refuses new work while a pause is requested.
- The `pause` hook returns `scope.pause(context).await`, which completes once
  every gate has acknowledged the pause. If the hook's deadline passes (a
  retryable error) or the host cancels it, the request is withdrawn and the
  workers keep running. The `resume` hook calls `scope.resume()`.
- The `stop` hook returns `scope.stop(context).await`. It cancels the scope's
  `token()`, closes the gates, aborts the workers for `StopMode::Abort`, and
  joins them within the hook's deadline. Workers still running at the deadline
  stay owned, and the retryable error lets a later stop finish the join. A
  failed or panicked worker makes `stop` fail terminally once every worker has
  been joined; an aborted worker is not an error.

Keep the scope until `stop` succeeds, because dropping it aborts any worker it
still owns. A component that owns no instance or activation work implements
every hook with `passive_lifecycle!()` inside its `#[async_trait]` impl. Its
`pause` succeeds immediately, so such a component runs no workers that could
produce output while paused.

Pausing or stopping a service can drop its `run` future. Pause any
independently owned workers in `pause` and resume them in `resume`. A listener
cannot treat a dropped `run` future as proof that its connections stopped; it
returns `unsupported` from `pause` if it cannot hold them.

#### Check the source against its standard

The feed is a lesson; a production source does more. It reports a file it
cannot read through its status, takes its configuration from secrets where it
holds credentials, and has tests for each lifecycle path. The
[source standard](../../../components/sources/STANDARD.md) is the checklist a
production source meets: lifecycle hooks, declared services, claims and
fingerprints, management, configuration, errors and tests.

**Summary.** A plugin is a set of factories built with the plugin SDK. A
source's factory publishes its configuration schema, declares the instance's
claims purely from its configuration and builds the component without doing
I/O; the graph fills in derived settings and plans updates from the schema's
change marks. The source publishes through `next`, implements the lifecycle
hooks and erases what it owns when it is removed or reset. Stockroom links
its plugin and loads it through the Host SDK like any other.

### 21. Write a reaction plugin

At the end of this chapter Stockroom's own reaction,
`stockroom.reaction/reorder-notifier`, appends a line to a supplier's order file for
each low-stock change, and `stockroom.reaction/reorder-list` keeps a file of the
current reorders from its starting state. You will have seen how a reaction's
completion and its failures decide what the graph does next.

#### Send reorders to the supplier's file

[notify.yaml](stockroom/notify.yaml) connects the feed and the query to the
notifier:

```yaml
# Stockroom's reorder notifier writes each low-stock change to the supplier's file.
version: 1
sources:
  inventory:
    kind: stockroom.source/warehouse-feed
    config:
      path: inventory.json
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    inputs: [inventory]
    config:
      query: >-
        MATCH (p:Product) WHERE p.quantity < p.minimum
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  supplier:
    kind: stockroom.reaction/reorder-notifier
    inputs: [low-stock]
    config:
      path: reorders.txt
      onPermanentFailure: stall
```

With the original inventory at quantity 8, run:

```sh
cargo run --locked --features plugins -- definition notify.yaml
```

Lower the quantity to 3 and save. Stockroom prints the line it wrote, and
`reorders.txt` holds the same line:

```text
reorder bolts: 3 on hand
```

Restocking writes `cancel reorder bolts`.

#### Choose what a successful `handle` means

The notifier's configuration is a file path and the permanent-failure policy
([notifier.rs](stockroom/src/extensions/notifier.rs)):

<!-- excerpt: stockroom/src/extensions/notifier.rs#notifier-configuration -->
```rust
pub(super) fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::ChangeClass::Runtime;
    // The notifier keeps no state: it writes from where its input resumes,
    // so a changed file only rebuilds it.
    Schema::new([
        Field::new(
            "path",
            String,
            true,
            "The supplier's order file; each reorder is appended as one line.",
        )
        .change(Runtime),
        Field::on_permanent_failure(),
    ])
}
```

Its factory declares a reaction and its completion:

<!-- excerpt: stockroom/src/extensions/notifier.rs#notifier-factory -->
```rust
pub(crate) struct ReorderNotifierFactory;

impl Factory for ReorderNotifierFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(REORDER_NOTIFIER, &schema(), ReactionCompletion::Handled)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// Deliveries are not keyed on the producer's identity, and the graph
    /// applies the configured policy to a change the supplier never accepts.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration = Configuration::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(configuration.on_permanent_failure))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let notifier = ReorderNotifier {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
            running: false,
        };
        Ok(Component::Reaction(Box::new(notifier)).into())
    }
}
```

A reaction's **completion** says what a successful `handle` proves
([Chapter 4](#4-maintain-an-application-view)): `Handled` when the work is
done, `Accepted` when it is only queued. The notifier returns from `handle`
after the line is written and flushed, so it declares `Handled`, in both its
metadata and its `completion` method.

`declare` returns `request.unkeyed_reaction(policy)`: the notifier does not
deduplicate its input by the producer's identity, and the graph applies the
configured permanent-failure policy to a change the supplier can never take.
The schema publishes that policy with `Field::on_permanent_failure()`, the
`onPermanentFailure` field every reaction shares. `path` is marked `runtime`:
the notifier keeps no state, so a new file needs only a new object.

#### Handle each change and classify its failures

`handle` receives one input envelope:

<!-- excerpt: stockroom/src/extensions/notifier.rs#notifier-handle -->
```rust
#[async_trait]
impl PluginReaction for ReorderNotifier {
    fn completion(&self) -> ReactionCompletion {
        // `handle` returns only after the line is in the supplier's file.
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(self.running, "the reorder notifier is not running");
        let batch = GraphChangeBatch::from_envelope(&input.envelope)?;
        let mut lines = String::new();
        for change in batch.changes() {
            // A change no retry can deliver: the graph applies onPermanentFailure.
            lines += &reorder_line(change).map_err(DeliveryFailure::permanent)?;
        }
        // The file may become writable again: the graph retries the same input.
        append(&self.configuration.path, &lines)
            .await
            .map_err(DeliveryFailure::transient)?;
        print!("{lines}");
        Ok(())
    }
}
```

`GraphChangeBatch::from_envelope` decodes the changes, and each carries its
operation and its `before` and `after` rows, the same shape the webhook
receiver prints. The notifier classifies each failure where it understands it,
with the rules of [Handle delivery failures](#handle-delivery-failures):

- A row it can never turn into an order, here a negative quantity, is
  `DeliveryFailure::permanent`. The graph applies `onPermanentFailure`.
- A file it cannot write is `DeliveryFailure::transient`: the graph keeps the
  input and calls `handle` again with it until the write succeeds.

A retried input repeats the whole envelope: if a write fails partway, the lines
already written are written again. A real supplier interface deduplicates by an
identity it can trust, which the next section provides.
[Chapter 25](#test-a-plugin-with-the-conformance-kit) tests the notifier with
the SDK's conformance kit.

**Try it.** With the lesson running and quantity 8:

1. Make the file read-only with `chmod 444 reorders.txt`, then lower the
   quantity to 4. Stockroom reports
   `component 'supplier' is retrying: error 3: transient delivery failure: Permission denied (os error 13)`,
   and the graph logs a warning for each attempt.
2. Run `chmod 644 reorders.txt`. Within the retry delay Stockroom prints
   `reorder bolts: 4 on hand` and `component 'supplier' recovered`.
3. Set the quantity to -1. The change can never be ordered, so the reaction
   stalls under `stall`. After the graph's own error log line, Stockroom
   prints:

   ```text
   Stockroom: component 'supplier' failed: error 3: permanent delivery failure: refusing to reorder bolts: quantity -1 is negative
   ```

   Stockroom stops with a failing status. Restore quantity 8 before the next
   lesson.

The `error 3:` prefix shows that the failure crossed the plugin boundary, even
though the plugin is linked into the program
([Load trusted code at the host](#load-trusted-code-at-the-host)).

#### Keep current results from a starting state

The notifier reports changes. A reaction that keeps a query's **current**
results, such as a view, a cache or a file that lists them, needs those
results at every start as well, including any that were there before it
started. It declares its input a **snapshot input**. Stockroom's
`stockroom.reaction/reorder-list` keeps a file that lists the current reorders
([reorder_list.rs](stockroom/src/extensions/reorder_list.rs)). Its factory
lists the input in `Capabilities::snapshot_inputs`:

<!-- excerpt: stockroom/src/extensions/reorder_list.rs#reorder-list-factory -->
```rust
pub(crate) struct ReorderListFactory;

impl Factory for ReorderListFactory {
    /// The `in` port is a snapshot input: the reaction keeps its current results.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(REORDER_LIST, &schema(), ReactionCompletion::Handled)
            .with_capabilities(Capabilities {
                snapshot_inputs: vec![PortId::input()],
                ..Capabilities::default()
            })
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Configuration::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(Default::default()))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let list = ReorderList {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
            reorders: BTreeMap::new(),
            starting: false,
            running: false,
        };
        Ok(Component::Reaction(Box::new(list)).into())
    }
}
```

At every start the host hands the reaction its input's starting state: the
query's current results, in one or more envelopes, through the
`SnapshotReader` that `snapshot_reader` returns for the port. It then ends the
starting state with `complete_starting_state`, also when the query gave none,
and delivers only the changes after it, with no gap and no duplicate:

<!-- excerpt: stockroom/src/extensions/reorder_list.rs#reorder-list-snapshot -->
```rust
#[async_trait]
impl SnapshotReader for ReorderList {
    /// One envelope of the input's current results: the first of a start
    /// replaces what the list held.
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        if !std::mem::replace(&mut self.starting, true) {
            self.reorders.clear();
        }
        self.apply(&input)
    }

    /// The starting state is complete, even when the query gave none.
    async fn complete_starting_state(&mut self, _port: &PortId) -> anyhow::Result<()> {
        if !std::mem::replace(&mut self.starting, false) {
            self.reorders.clear();
        }
        self.write().await?;
        println!("Reorder list restored: {}.", self.count());
        Ok(())
    }
}
```

The first envelope of a start replaces what the list held, later ones add to
it, and `complete_starting_state` writes the file. A start with no starting
state empties the list. `handle` applies each later change in the same way and
rewrites the file:

<!-- excerpt: stockroom/src/extensions/reorder_list.rs#reorder-list-handle -->
```rust
#[async_trait]
impl PluginReaction for ReorderList {
    fn snapshot_reader(&mut self, port: &PortId) -> Option<&mut dyn SnapshotReader> {
        (port == &PortId::input()).then_some(self as &mut dyn SnapshotReader)
    }

    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(self.running, "the reorder list is not running");
        self.apply(&input).map_err(DeliveryFailure::permanent)?;
        self.write().await.map_err(DeliveryFailure::transient)?;
        println!("Reorder list updated: {}.", self.count());
        Ok(())
    }
}
```

A reaction that declares no snapshot input receives changes only, as the
notifier does. It can still read a producer's current output when it needs
it, through the `output_snapshot_reads` host service
([Declare host services](#declare-host-services)).

**Try it.** This lesson needs the `persistence` feature as well as `plugins`,
for the RocksDB store of Part III. [current.yaml](stockroom/current.yaml)
keeps the query on a RocksDB store, `shelf`, so its results survive a restart.
A persistent query requires inputs it can read again after a restart, so the
query reads the volatile feed through a `qos` pipe kept on the same store
([Select a transport policy](#select-a-transport-policy)). These are the
entries that differ from `notify.yaml`:

```yaml
stateStores:
  shelf:
    kind: drasi.state-store/rocksdb
    config:
      path: state/shelf
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    stateStore: shelf
    inputs:
      - from: inventory
        pipe: {kind: qos, capacity: 64, stateStore: shelf}
reactions:
  reorder-list:
    kind: stockroom.reaction/reorder-list
    inputs: [low-stock]
    config:
      path: reorder-list.txt
```

With the original inventory at quantity 8, run:

```sh
cargo run --locked --features plugins,persistence -- definition current.yaml
```

```text
Reorder list restored: 0 reorders.
Ready: running current.yaml. Ctrl-C stops.
```

Lower the quantity to 3 and save. Stockroom prints
`Reorder list updated: 1 reorder.`, and `reorder-list.txt` holds
`bolts: 3 on hand`. Press Ctrl-C, delete `reorder-list.txt`, and run the same
command again without changing the inventory:

```text
Reorder list restored: 1 reorder.
Ready: running current.yaml. Ctrl-C stops.
```

The file is back, with `bolts: 3 on hand`. No change reached the reaction: the
query reopened its results from `state/shelf`, and the reaction rebuilt the
file from them. Restock to 8 and the list empties. Delete `state/shelf` to
start afresh.

#### Track deliveries with the host's delivery runner

An ordinary reaction completes a whole input or none of it. A **delivery
reaction** lets the host's `DeliveryRunner` record the completion of each
operation, so that after a failure or a restart delivery resumes at the first
unfinished operation instead of repeating the input
([Chapter 13](#13-complete-business-work)). Its factory:

- declares `HostServices::delivery_reaction` as `DeliveryReactionMode::External`
  in its `Capabilities::services`, with `Handled` completion;
- publishes `wire::kind_lists::delivery_reaction()` as its kind lists and
  returns `request.delivery_reaction(guarantee, policy)` from `declare`, where
  the guarantee is `ExactlyOnce` or `AtLeastOnce`;
- returns `Component::DeliveryReaction` with a component that implements
  `DeliveryHandler` instead of `PluginReaction`.

`DeliveryHandler::handle` receives one `DeliveryItem` at a time: one operation
of an input envelope. Return success only after the destination has completed
the operation, and send the item's `id` with it: the ID is stable across
retries and restarts, so the destination can recognize a repeat. A recorded
completion cannot make a remote effect atomic: an effect that succeeded just
before a crash can repeat, which is why the destination deduplicates by the ID.

The guarantee decides what the runner does. `ExactlyOnce` keeps the runner's
record in the store bound to the reaction's `delivery` slot, which must
provide `persistence`, and requires `exactlyOnceDelivery` of each input: a
producer with a durable output identity that can replay its output. An
`AtLeastOnce` reaction reads any producer with an output identity, including a
volatile one. It keeps no record of its own: a retried input delivers its
operations again from the first, and the destination drops the repeats by
their IDs.

The `drasi.reaction/http-delivery` and `drasi.reaction/grpc-delivery` kinds and
the stored-procedure reactions in the
[plugin catalogue](../../../docs/reference/plugins.md#reactions) are delivery
reactions; the webhook of Chapters 5 and 9, `drasi.reaction/http`, is
an ordinary reaction. Their IDs differ too: the webhook's
`x-drasi-delivery-id` names an output position
(`{component}/{port}/{incarnation}/{sequence}.{ordinal}`), while a delivery
runner's `drasi-delivery-v1-…` ID is a digest of the operation it tracks.

#### Alternative: track the notifier's deliveries

**Alternative.** This lesson needs the `persistence` feature as well as
`plugins`, for the RocksDB store of Part III.

`stockroom.reaction/tracked-notifier` is the reorder notifier as an exactly-once
delivery reaction ([tracked.rs](stockroom/src/extensions/tracked.rs)). It
shares the notifier's configuration, and its factory declares the delivery
service:

<!-- excerpt: stockroom/src/extensions/tracked.rs#tracked-factory -->
```rust
pub(crate) struct TrackedNotifierFactory;

impl Factory for TrackedNotifierFactory {
    /// The host's delivery runner tracks this reaction's operations.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(TRACKED_NOTIFIER, &schema(), ReactionCompletion::Handled)
            .with_capabilities(Capabilities {
                services: HostServices {
                    delivery_reaction: Some(DeliveryReactionMode::External),
                    ..HostServices::default()
                },
                ..Capabilities::default()
            })
            .with_kind_capabilities(kind_lists::delivery_reaction())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// Exactly once: each input must carry a durable producer identity,
    /// from which the runner derives every operation's delivery ID.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration = Configuration::parse(request.request.configuration.clone())?;
        Ok(request.delivery_reaction(
            DeliveryGuarantee::ExactlyOnce,
            configuration.on_permanent_failure,
        ))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let notifier = TrackedNotifier {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
        };
        Ok(Component::DeliveryReaction(Box::new(notifier)).into())
    }
}
```

Its handler writes one operation, prefixed with the operation's delivery ID:

<!-- excerpt: stockroom/src/extensions/tracked.rs#tracked-handle -->
```rust
#[async_trait]
impl DeliveryHandler for TrackedNotifier {
    /// One operation: one change of the input envelope.
    async fn handle(&mut self, item: DeliveryItem<'_>) -> anyhow::Result<()> {
        let batch = GraphChangeBatch::from_envelope(item.envelope)?;
        let change = batch
            .changes()
            .get(item.position.operation())
            .ok_or_else(|| anyhow::anyhow!("the operation is not in its envelope"))?;
        let line = reorder_line(change).map_err(DeliveryFailure::permanent)?;
        // The ID is the same on every attempt, so the supplier can skip a repeat.
        let line = format!("{} {line}", item.id);
        append(&self.configuration.path, &line)
            .await
            .map_err(DeliveryFailure::transient)?;
        print!("{line}");
        Ok(())
    }
}
```

`item.position.operation()` is the operation's index in its envelope, so the
handler decodes the envelope and takes that one change. The failures are
classified as the notifier classifies them.

[tracked.yaml](stockroom/tracked.yaml) gives the reaction what exactly-once
delivery requires:

```yaml
# The tracked notifier: the host records each delivered reorder in a RocksDB store.
version: 1
stateStores:
  ledger:
    kind: drasi.state-store/rocksdb
    config:
      path: state/ledger
sources:
  inventory:
    kind: stockroom.source/warehouse-feed
    config:
      path: inventory.json
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    stateStore: ledger
    inputs:
      - from: inventory
        pipe: {kind: qos, capacity: 64, stateStore: ledger}
    config:
      query: >-
        MATCH (p:Product) WHERE p.quantity < p.minimum
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  supplier:
    kind: stockroom.reaction/tracked-notifier
    inputs: [low-stock]
    stateStore: ledger
    delivery:
      maxStreams: 4
      receiptsPerStream: 64
    config:
      path: reorders.txt
      onPermanentFailure: stall
```

- `ledger` is a RocksDB store, which provides `persistence`. Stockroom links
  the RocksDB state store when it is built with `persistence`
  ([Write a state store](#write-a-state-store) shows how a store is
  linked).
- The query keeps its state on `ledger`, so its output has a durable identity
  and can be replayed: the reaction's input provides `exactlyOnceDelivery`.
  A persistent query requires inputs it can read again after a restart. The
  volatile feed's output cannot be, so the query reads the feed through a
  `qos` pipe kept on the same store
  ([Select a transport policy](#select-a-transport-policy)).
- The reaction's `stateStore` is the store its `delivery` slot is bound to, and
  `delivery` sizes the runner's record: the input streams it tracks and the
  receipts it keeps for each.

Leave out the reaction's `stateStore` and the definition is refused at
`reactions.supplier.delivery`, because the reaction requires `persistence` of
its delivery tracking; leave the query on the memory store and it is refused
at the reaction's input, because the query's output identity is volatile. With
the original inventory at quantity 8 and no `reorders.txt`, run:

```sh
cargo run --locked --features plugins,persistence -- definition tracked.yaml
```

Lower the quantity to 3, then to 4, then restock. Each line starts with its
delivery ID:

```text
drasi-delivery-v1-e43019e3dd25e2bc22f0d96a2a7e889322d5d759cc4b17af6166fd82d90aff44 reorder bolts: 3 on hand
drasi-delivery-v1-3b809fc647c32e560cc379c735a2c0e2a203497173758fc8ae9fa637a8851222 reorder bolts: 4 on hand
drasi-delivery-v1-425cec5b45aee6706516d402ec0be7729e7477939afa9c43f9e843c9c507ee7d cancel reorder bolts
```

The IDs differ from run to run. Press Ctrl-C and run the same command again.
The query reopens its state in `state/ledger`, and the restarted feed's
changes are newer than any change the query saved, so it applies them. Lower
the quantity to 2, then restock, and two more lines follow:

```text
drasi-delivery-v1-a89b36b3c4fb1ee742bd4062c682c9ebc9bc30fa091b648e729e2395af74e520 reorder bolts: 2 on hand
drasi-delivery-v1-c29c893cc694abe64ba3932b9a7a8bbaf91349c222d42790ca9a8120f41a26a1 cancel reorder bolts
```

Delete `state/ledger` and `reorders.txt` to start the lesson afresh.

**Try it.** Repeat the failure of
[Handle each change and classify its failures](#handle-each-change-and-classify-its-failures):
run `chmod 444 reorders.txt`, lower the quantity, and run
`chmod 644 reorders.txt` a few seconds later. Each warning the graph logs
names the operation it is retrying, and the line Stockroom finally writes
carries the same ID:

```text
WARN drasi_lib::graph::engine::reaction_batching: Reaction … delivery attempt 1 failed; retrying the same input in …: operation drasi-delivery-v1-a117…1858 did not complete: …
drasi-delivery-v1-a117…1858 reorder bolts: 4 on hand
```

A supplier that remembers the IDs it has accepted can drop a repeat.

#### Write effects in the host's transaction

When the reaction's effect is a write to the same store the host commits to, it
can be exact: a **transactional delivery reaction** writes each operation's
effect and its completion record in one host transaction. Declare
`DeliveryReactionMode::Transactional`, return
`Component::TransactionalDeliveryReaction`, and implement
`PluginTransactionalDeliveryReaction::handle(item, context)`, writing only
through the `HostTransactionContext` it receives. Such a reaction has no
workers, no external effects and no commit of its own, and delivers exactly
once.
Stockroom's saved reorders are this pattern, built in process
([Commit local business state with completion](#commit-local-business-state-with-completion)).

#### Check the reaction against its standard

The [reaction standard](../../../components/reactions/STANDARD.md) is the
checklist a production reaction meets: lifecycle hooks, declared services,
starting state, its delivery profile, delivery failures, operator output,
configuration, management and tests.

**Summary.** A reaction declares its completion, and `handle` returns only when
that completion is true. It classifies each failure: transient failures are
retried with the same input, and permanent ones follow `onPermanentFailure`. A
reaction that keeps current results declares a snapshot input and receives
its input's starting state at every start. A
delivery reaction lets the host record each operation's completion and gives
the destination a stable delivery ID; a transactional one commits its effects
and their completion together in the host's transaction.

### 22. Write a continuous model plugin

At the end of this chapter Stockroom's own continuous model,
`stockroom.continuous-model/reorder-priority`, replaces the query: it keeps one `Reorder` node
for each product below its minimum and marks the urgent ones, and
`stockroom.continuous-model/stored-priority` does the same on the SDK's stateful runtime, with
reorders that survive a restart. You will know how a continuous model keeps
state, numbers its output and is updated.

#### Prioritize reorders

[priority.yaml](stockroom/priority.yaml) connects the three Stockroom plugins:

```yaml
# Stockroom's reorder-priority model replaces the query.
version: 1
sources:
  inventory:
    kind: stockroom.source/warehouse-feed
    config:
      path: inventory.json
continuousModels:
  reorders:
    kind: stockroom.continuous-model/reorder-priority
    inputs: [inventory]
    config:
      urgentPercent: 50
reactions:
  supplier:
    kind: stockroom.reaction/reorder-notifier
    inputs: [reorders]
    config:
      path: reorders.txt
      onPermanentFailure: stall
```

With the original inventory at quantity 8, run:

```sh
cargo run --locked --features plugins -- definition priority.yaml
```

Set the quantity to 3, then to 2. A reorder is urgent when the quantity is below
`urgentPercent` of the minimum, here 2.5:

```text
reorder bolts: 3 on hand (normal)
reorder bolts: 2 on hand (urgent)
```

Restocking writes `cancel reorder bolts`.

#### Keep the model's state

A continuous model turns changes on its input into changes on its output, and
usually needs state to do it ([priority.rs](stockroom/src/extensions/priority.rs)):

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-state -->
```rust
struct ReorderPriority {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    /// Every product's stock, by SKU, so that a change carrying only some
    /// properties can be completed.
    products: BTreeMap<String, Stock>,
    /// The Reorder nodes the model has published, by SKU.
    reorders: BTreeMap<String, Reorder>,
    /// The instance and graph the model runs in, which scope its output's
    /// numbering.
    scope: (String, String),
    /// The output's identity, with the incarnation of the first start.
    identity: Option<GraphProducerIdentity>,
    sequence: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct Reorder {
    quantity: i64,
    minimum: i64,
    priority: &'static str,
}
```

The model keeps every product's stock, because an update can carry only some
properties, and the reorders it has published, so that it can say what changed.
This state is in memory: a new object starts empty.

#### Transform input into output changes

The graph calls `transform` with one input envelope at a time and forwards what
it returns:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-transform -->
```rust
#[async_trait]
impl PluginContinuousModel for ReorderPriority {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            input.port == PortId::input(),
            "unknown input port {}",
            input.port
        );
        let mut changes = Vec::new();
        for change in GraphChangeCodec::decode_changes(&input.envelope)? {
            let (sku, stock) = match &change {
                SourceChange::Insert { element }
                | SourceChange::Update { element, .. }
                | SourceChange::Replace { element } => {
                    let Some(sku) = string(element, "sku") else {
                        continue;
                    };
                    let previous = self.products.get(&sku).copied().unwrap_or_default();
                    let stock = Stock {
                        quantity: integer(element, "quantity").unwrap_or(previous.quantity),
                        minimum: integer(element, "minimum").unwrap_or(previous.minimum),
                    };
                    self.products.insert(sku.clone(), stock);
                    (sku, Some(stock))
                }
                SourceChange::Delete { metadata } => {
                    let sku = metadata.reference.element_id.to_string();
                    self.products.remove(&sku);
                    (sku, None)
                }
                SourceChange::Future { .. } => continue,
            };
            let reorder = stock
                .filter(|stock| stock.quantity < stock.minimum)
                .map(|stock| self.reorder(stock));
            match (self.reorders.get(&sku), reorder) {
                (None, Some(new)) => changes.push(SourceChange::Insert {
                    element: self.element(&sku, &new),
                }),
                (Some(old), Some(new)) if old != &new => changes.push(SourceChange::Replace {
                    element: self.element(&sku, &new),
                }),
                (Some(_), None) => changes.push(SourceChange::Delete {
                    metadata: self.metadata(&sku),
                }),
                _ => continue,
            }
            match reorder {
                Some(new) => self.reorders.insert(sku, new),
                None => self.reorders.remove(&sku),
            };
        }
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        self.sequence += 1;
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            self.configuration.stream.clone(),
            self.sequence,
        )?;
        let identity = self
            .identity
            .as_ref()
            .context("the model has not started")?;
        GraphProducerProgress::annotate(&mut envelope, identity, self.sequence)?;
        Ok(vec![OutputEnvelope {
            execution_context: input.execution_context,
            port: PortId::output(),
            envelope,
        }])
    }
}
```

`transform` refuses an input port it does not have. For each product it works
out whether a reorder is needed and compares the result with the published
one, emitting an `Insert` for a new reorder, a `Replace` for a changed one and
a `Delete` for one that is no longer needed. `derive_changes` encodes the
output with the input's metadata, and `GraphProducerProgress::annotate` marks it
with the model's position: its producer identity and sequence. A subscriber
uses that position to order the model's output and to recognize a repeat.

#### Declare the model and its identity

`FactoryMetadata::continuous_model` declares one graph-change input, `in`, and
one output, `out`:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-factory -->
```rust
pub(crate) struct ReorderPriorityFactory;

impl Factory for ReorderPriorityFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(REORDER_PRIORITY, &schema())
            // Each Reorder node is keyed by this component's ID and the SKU.
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(kind_lists::volatile_continuous_model())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// The model keeps its state in memory, so its output carries a new
    /// volatile identity every time it is built.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        serde_json::from_value::<Configuration>(request.request.configuration.clone())?;
        Ok(request.volatile_continuous_model())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let model = ReorderPriority {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: serde_json::from_value(request.configuration.clone())?,
            products: BTreeMap::new(),
            reorders: BTreeMap::new(),
            scope: request.scope.as_ref().map_or_else(
                || ("volatile".to_owned(), "volatile".to_owned()),
                |scope| (scope.instance_id.clone(), scope.graph_id.clone()),
            ),
            identity: None,
            sequence: 0,
        };
        Ok(Component::ContinuousModel(Box::new(model)).into())
    }
}
```

The model keeps its state in memory, so a rebuilt model starts empty and numbers
its output again. `request.volatile_continuous_model()` declares exactly that: a
**volatile** producer identity, new on every construction. The kind lists come
from `kind_lists::volatile_continuous_model()`, and every claim a declaration
makes must lie within them. `with_record_namespace(RecordNamespace::ComponentId)`
states that the records on its output carry the model's component ID as their
namespace, as the `Reorder` nodes do. A model's records are new elements
derived from its input, so they take a namespace of their own rather than the
input's; the component ID is the model's stable identity, as it is for a
source plugin ([Chapter 2](#describe-entities-not-query-results)). A query's
output likewise has its own namespace (Chapter 4).

The identity is created at the first start:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-lifecycle -->
```rust
#[async_trait]
impl PluginComponent for ReorderPriority {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, context: &mut StartContext) -> LifecycleResult {
        if self.identity.is_none() {
            self.identity = Some(GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.configuration.stream.clone(),
                context.output_incarnation(&PortId::output())?,
            )?);
        }
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        Ok(())
    }
}
```

`GraphProducerIdentity::volatile` takes the instance and graph the numbering
belongs to, then the component, its output stream and the output's
incarnation. The factory keeps the instance and graph IDs from the create
request's `scope`; a request without one, such as a direct test, gets the
placeholder `"volatile"`. `StartContext::output_incarnation` is the
incarnation the graph assigned the output. A plugin never chooses one, and the same object gets the same value at
every start, so the identity is kept across a stop and a start.

#### Plan updates from fingerprints

`urgentPercent` is the model's only setting:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-configuration -->
```rust
fn urgent_percent() -> i64 {
    50
}

/// `urgentPercent` is unmarked, so it is a state setting: the reorders the
/// model holds were prioritized with the old value.
fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::definition::DerivedSetting;
    Schema::new([
        Field::new("stream", String, true, "The stream of the `out` port.")
            .derived(DerivedSetting::Stream),
        Field::new(
            "urgentPercent",
            Integer,
            false,
            "A reorder is urgent when the quantity is below this percentage of the minimum.",
        )
        .default(urgent_percent())
        .minimum(1)
        .maximum(100),
    ])
}
```

The field is unmarked, so it is a state setting: every reorder the model holds
was prioritized with the old value. When a running application changes it
([Change a component's configuration](#change-a-components-configuration)), the
SDK's fingerprints put the change in the state class, and the graph replaces the
model with a new one. A `runtime` mark would rebuild the object but keep what
it holds, and a `live` mark would let the running object take the value, which
needs `Capabilities::management`, its `update_modes` and a `PluginManagement`
that applies it. Mark a field only as weak as its effect on the output allows.

**Try it.** Stop Stockroom, set `urgentPercent` to 20 in `priority.yaml`,
restore quantity 8, delete `reorders.txt` and run the lesson again. Set the
quantity to 2: the reorder is `normal`, because 2 is not below 20% of 5.
Fingerprints are also why a predictable component ID changes with such a
setting: the model is a different component.

#### Choose the stateful runtime and indexed processing

The reorder-priority model is volatile and keeps its state in its own fields.
A continuous model whose state must survive a restart, or that serves
snapshots and replays to its subscribers, is built on the plugin SDK's
**stateful continuous model** runtime instead. `StatefulContinuousModel` is the
component, and you supply a `ContinuousModelLogic`: how a batch of input
changes updates your state and which output changes it produces. The runtime
owns the rest: the lifecycle, volatile, atomic and non-atomic storage, the
producer identity, committed input progress, bootstrap, replay of unconfirmed
output, rebuild and the output readers. The query, view, stateful middleware
and geometry models run on it.

The runtime keeps its state in the host's stores through **indexed
processing**: the factory declares `Capabilities::indexed_processing` and the
component receives `HostProcessing` in `ServiceBindings::processing`, bound to
the store the definition names in the component's `stateStore`. A persistent
store makes the model's state and retained output survive a restart, as the
persistent query of [Chapter 10](#10-make-query-state-durable) does.
`continuous_model::HostState` gives your logic the same element index and
named tables the query uses, through the `continuous_model::ModelState` trait.
The host requires `indexedState` from the resource bound to `processing`.
The
[stateful continuous model](../../../components/continuous-models/STANDARD.md#stateful-continuous-models)
section of the standard lists the hooks, the shared settings and the update
rules the runtime applies.

Stockroom's `stockroom.continuous-model/stored-priority`
([stored_priority.rs](stockroom/src/extensions/stored_priority.rs)) is the
reorder-priority model on the runtime. Its schema adds the runtime's shared
settings (`bootstrap`, `volatile`, `recovery`, `outboxCapacity` and the
others) to its own, and its factory publishes the runtime's capabilities and
builds a `StatefulContinuousModel` around its logic:

<!-- excerpt: stockroom/src/extensions/stored_priority.rs#stored-factory -->
```rust
pub(crate) struct StoredPriorityFactory;

impl Factory for StoredPriorityFactory {
    /// The runtime's capabilities: snapshots and replay of the output, and
    /// state in the store the definition names.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STORED_PRIORITY, &schema())
            .with_capabilities(continuous_model::capabilities(false))
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }

    fn configuration(&self) -> Schema {
        schema()
    }

    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        Configuration::parse(&request.request.configuration)?;
        continuous_model::declare(request)
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        continuous_model::validate_reconstruction(request)?;
        let configuration = Configuration::parse(&request.configuration)?;
        let settings = continuous_model::Settings {
            stream: configuration.stream.clone(),
            capacity: continuous_model::output_capacity(request)?,
            dataset: request.id.to_string(),
            // Saved state is reused only while this value is the same.
            identity: serde_json::json!({"urgentPercent": configuration.urgent_percent}),
            source_transactions: None,
        };
        let logic = StoredPriority {
            namespace: request.id.to_string(),
            configuration,
            state: HostState::default(),
        };
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("the stored priority model requires host-owned processing")?,
                logic,
                settings,
            )?))
            .into(),
        )
    }
}
```

`Settings::identity` is the configuration the saved state was built from: the
runtime reuses saved state only while it is the same, so a changed
`urgentPercent` rebuilds the reorders instead of mixing two thresholds. The
logic keeps no fields of its own: each product's latest image is in the
runtime's element index, and each reorder in a named table:

<!-- excerpt: stockroom/src/extensions/stored_priority.rs#stored-logic -->
```rust
#[async_trait]
impl ContinuousModelLogic for StoredPriority {
    type State = ();
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    fn bind(&self, context: &Arc<HostProcessingContext>) -> anyhow::Result<Box<dyn Send>> {
        self.state.bind(context)
    }

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> anyhow::Result<Arc<()>> {
        Ok(Arc::new(()))
    }

    fn prepare(
        &self,
        input: &ChangeEnvelope,
        _scope: Option<ComponentId>,
        _source: Option<ComponentId>,
        _phase: QueryObservationPhase,
    ) -> anyhow::Result<Vec<SourceChange>> {
        Ok(GraphChangeCodec::decode_changes(input)?)
    }

    /// Applies a batch to the stored products and returns the reorders it
    /// adds, changes or removes. The runtime commits the stored state, the
    /// input position and the output together.
    async fn evaluate(
        &self,
        _state: &(),
        changes: &mut Vec<SourceChange>,
        _phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> anyhow::Result<Vec<SourceChange>> {
        let mut output = Vec::new();
        for input in continuous_model::apply_inputs(&self.state, changes).await? {
            let product = input.current.as_ref().or(input.previous.as_ref());
            let Some(sku) = product.and_then(|product| string(product, "sku")) else {
                continue;
            };
            let reorder = input
                .current
                .as_ref()
                .and_then(|product| self.reorder(product));
            let stored: Option<Reorder> =
                continuous_model::get_value(&self.state, REORDERS, &sku).await?;
            let time = input.effective_from;
            match (&stored, &reorder) {
                (None, Some(new)) => output.push(SourceChange::Insert {
                    element: self.element(&sku, new, time),
                }),
                (Some(old), Some(new)) if old != new => output.push(SourceChange::Replace {
                    element: self.element(&sku, new, time),
                }),
                (Some(_), None) => output.push(SourceChange::Delete {
                    metadata: self.metadata(&sku, time),
                }),
                _ => continue,
            }
            match reorder {
                Some(new) => continuous_model::set_value(&self.state, REORDERS, &sku, &new).await?,
                None => self.state.delete_value(REORDERS, &sku).await?,
            }
        }
        Ok(output)
    }

    fn project(
        &self,
        input: &ChangeEnvelope,
        _changes: Vec<SourceChange>,
        output: Vec<SourceChange>,
        sequence: u64,
    ) -> anyhow::Result<Option<ChangeEnvelope>> {
        derive_output(input, &output, &self.configuration.stream, sequence)
    }
}
```

`apply_inputs` applies a batch to the element index and returns each touched
product's image before and after it, so a change that carries only some
properties is completed from the stored image. `evaluate` compares the new
reorder with the stored one, as `transform` does with its field, and the
runtime commits the stored products and reorders, the input position and the
output together. `project` turns the output changes into the output envelope,
numbered by the runtime, which also owns the producer identity.

**Try it.** This lesson needs the `persistence` feature.
[stored.yaml](stockroom/stored.yaml) keeps the model on a RocksDB store, reads
the feed through a `qos` pipe on the same store, and sends the reorders to
Chapter 21's reorder list. Delete `reorder-list.txt`, set the quantity to 8,
and run:

```sh
cargo run --locked --features plugins,persistence -- definition stored.yaml
```

Lower the quantity to 3: `reorder-list.txt` holds `bolts: 3 on hand (normal)`.
Press Ctrl-C, delete `reorder-list.txt`, and run the same command again. The
model reopens its reorders from `state/stored`, and the reorder list gets
them back as its starting state: `Reorder list restored: 1 reorder.`, and the
file holds the same line. Lower the quantity to 2, below half the minimum,
and the line becomes `bolts: 2 on hand (urgent)`. The volatile
`reorder-priority` keeps its reorders in a field, so after a restart it starts
empty and offers no starting state. Delete `state/stored` to start afresh.

Time-driven work that must survive a restart negotiates `scheduled_processing`
beside indexed processing. Use `HostProcessingContext` to request, replace or
cancel work, then claim and explicitly complete due work;
`processing.scheduling().wakeup_source()` connects it to the graph's wakeup
hook. Requests, state and retained output commit together, so only committed
deadlines become visible, and a replaced or cancelled request cannot be
completed by a stale claim. It needs an atomic persistent store, such as
RocksDB, and persistent checkpoints; a memory or non-atomic store refuses it.
Its requests are [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits).
A committed completion does not make external delivery exactly once. The
[plugin SDK guide](../../../components/plugin-sdk/README.md) and a
[delayed-emission fixture](../../../components/host-sdk/tests/fixtures/scheduling_fixture.rs)
show the complete service contract. Query temporal functions already use the
graph's committed wakeups and need none of this.

#### Validate custom records

Graph changes (including query results, which are ordinary nodes) use the standard codec. A custom binary
continuous model can instead define a `SchemaDescriptor` and executable
`RecordValidator`. Validate both identity and payload; image-less deletions
still need identity validation.

For a one-byte quantity record, the core checks can be expressed as:

<!-- illustration: quantity-validator -->
```rust
struct QuantityValidator;

impl RecordValidator for QuantityValidator {
    fn validate_identity(
        &self,
        _schema: &SchemaDescriptor,
        id: &RecordId,
    ) -> std::result::Result<(), RecordValidationError> {
        if id.namespace() != "sku"
            || id.value().is_empty()
            || std::str::from_utf8(id.value()).is_err()
        {
            return Err(RecordValidationError::new("identity", "expected a UTF-8 sku"));
        }
        Ok(())
    }

    fn validate(
        &self,
        schema: &SchemaDescriptor,
        id: &RecordId,
        image: RecordImage,
        payload: &[u8],
    ) -> std::result::Result<(), RecordValidationError> {
        self.validate_identity(schema, id)?;
        if image != RecordImage::Full || payload.len() != 1 {
            return Err(RecordValidationError::new("image", "expected one full quantity byte"));
        }
        Ok(())
    }
}
```

Associate this validator with one exact descriptor through `Schema::new`;
construct records and references with their validating constructors. If one
validator is reused across descriptors, check the descriptor-specific contract
too. A schema name alone does not establish compatibility.

The [finite graph example](../../../examples/runtime/graph.rs) shows a
complete custom-binary source, transformations, and collecting reaction.
Custom records connect directly to ports declaring the same schema. They do not
become query graph elements without a codec or an intentional conversion step,
because a query's input port declares graph-change.

#### Implement honest recovery and transport extensions

`ComponentRecovery` defaults to unknown. `stateless()` is valid only for
a deterministic transformation preserving replay identity without hidden state,
workers, timers, or external effects. Stateful processing must identify the
transaction and progress owner it relies on.

Durable producers bind their output destinations and confirm delivery.
Confirmation follows acceptance by every outgoing branch, not downstream
business handling. Retain unfinished output after failure or cancellation. A
continuous model declares `Capabilities::durable_output` and returns a
`PluginDurableOutput` handler: `delivery_completed` trims output that every
destination has accepted, and `resume_delivery` marks retained output for
replay once the host has bound the destinations again.

A custom `PipeProvider` supplies an owned sender, receiver, and lifecycle control,
along with side-effect-free capability descriptions. Bind the provider's state
through declared resource dependencies and validate it before creating the pipe.
Multicast must identify its shared journal and independent subscribers rather
than append once per edge.

Wake blocked senders/receivers on closure. `close` ends new admission while
permitting supported drain; `cancel` requests interruption.
`is_idle` must account for buffered, replayable, and provider-in-flight work
after the producer is parked. If the provider cannot prove that boundary,
return an error rather than infer drain from an empty local queue.

For explicit query scheduling, `QuerySchedulingResource` and
`QueryScheduledSource` connect a query's due-work view to typed
notifications. They do not invent source changes or destructively remove
scheduled work outside the query transaction.

#### Check the model against its standard

The [continuous model standard](../../../components/continuous-models/STANDARD.md)
is the checklist a production continuous model meets: the stateful runtime,
ports, declared capabilities and keyed inputs, lifecycle hooks, durable
output, bootstrap relay, transactions, management and tests.

**Summary.** A continuous model keeps the state it needs, turns each input
envelope into output changes, and marks its output with its producer identity
and sequence. Its declaration states whether that identity is volatile or
durable, and its schema's change marks decide whether a new setting replaces
the model, rebuilds it or is taken in place. A model whose state must survive a
restart is built on the stateful runtime over the host's indexed processing.

### 23. Write a bootstrap provider plugin

At the end of this chapter Stockroom's own bootstrap provider,
`stockroom.bootstrap-provider/warehouse-snapshot`, gives every new subscriber of the warehouse
feed the stock file's current products. You will know how a provider serves
snapshot sessions, what its completion promises, and how a provider paired
with its source hands over to the source's live changes and catches a
returning subscriber up.

#### Give new subscribers the current stock

The warehouse feed of Chapter 20 publishes each product once, on the read
that first finds it, and after that only differences. A query that starts
with the feed hears about every product. A query added while the feed runs
([Chapter 18](#18-change-a-running-application)) hears only the changes made
after it arrives: the feed never repeats the products it already published.
A bootstrap provider closes that gap: it gives each new subscriber the
**starting state** it subscribes from.

[snapshot.yaml](stockroom/snapshot.yaml) is the notifier lesson with a
provider on the feed's `bootstrap` input:

```yaml
# The warehouse snapshot gives each new subscriber the feed's current products.
version: 1
sources:
  inventory:
    kind: stockroom.source/warehouse-feed
    bootstrap:
      provider: warehouse-snapshot
    config:
      path: inventory.json
bootstrapProviders:
  warehouse-snapshot:
    kind: stockroom.bootstrap-provider/warehouse-snapshot
    config:
      path: inventory.json
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    inputs: [inventory]
    config:
      query: >-
        MATCH (p:Product) WHERE p.quantity < p.minimum
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  supplier:
    kind: stockroom.reaction/reorder-notifier
    inputs: [low-stock]
    config:
      path: reorders.txt
      onPermanentFailure: stall
```

The source names the provider in `bootstrap`, as the PostgreSQL source of
Chapter 9 names its snapshot. When the query subscribes, it asks the feed for
a **bootstrap session**; the feed relays the session to the provider on its
`bootstrap` input, and the provider answers it with the file's products. The
query starts from those products and then follows the feed's changes.

With the original inventory at quantity 8, run:

```sh
cargo run --locked --features plugins -- definition snapshot.yaml
```

Lower the quantity to 3 and save: Stockroom prints
`reorder bolts: 3 on hand`. Restocking prints `cancel reorder bolts`, as in
Chapter 21.

**Try it.** Stop Stockroom, set the quantity to 3 and delete `reorders.txt`.

1. Run `notify.yaml`. Stockroom prints `reorder bolts: 3 on hand` as soon as
   it starts: the feed's first read publishes the bolts as a new product, and
   the query adds them to its result. Stop it.
2. Run `snapshot.yaml`. Stockroom prints nothing. The query started from the
   snapshot, which already held the low bolts, and a starting state is not a
   change, so the query published nothing. The feed's first read then
   repeated the bolts unchanged, which changes nothing either.
3. Restock to 8. Stockroom prints `cancel reorder bolts`: the query knew the
   bolts were low from its starting state, and removing them is a change.

A starting state is what a subscriber's own results are built from; a
reaction plugin that must act on results that already exist declares snapshot
inputs, as in
[Keep current results from a starting state](#keep-current-results-from-a-starting-state).

The provider's value shows with a late subscriber. The starter's test adds a
second query to a running Stockroom, as Chapter 18 adds components, once with
`snapshot.yaml` and once with `notify.yaml`:

```sh
cargo test --locked --features plugins warehouse_snapshot
```

```text
test connect::tests::warehouse_snapshot_serves_a_late_subscriber ... ok
```

With the provider, the late query's results hold the low bolts. Without it,
they stay empty until the bolts change again.

#### Serve snapshot sessions

A bootstrap provider has its own factory trait, `BootstrapFactory`. Its
configuration is a schema, as for any plugin
([snapshot.rs](stockroom/src/extensions/snapshot.rs)):

<!-- excerpt: stockroom/src/extensions/snapshot.rs#snapshot-configuration -->
```rust
/// Both settings decide the starting state a subscriber gets, so both are
/// state settings.
fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    Schema::new([
        Field::new(
            "path",
            String,
            true,
            "The warehouse's stock file: a JSON array of products.",
        ),
        Field::new(
            "warehouse",
            String,
            false,
            "Serve only this warehouse's products.",
        )
        .default_description("Every warehouse."),
    ])
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    path: String,
    #[serde(default)]
    warehouse: Option<String>,
}

impl Configuration {
    fn parse(value: &serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        Ok(configuration)
    }
}
```

The file and the warehouse decide what a subscriber starts from, so both are
state settings. The provider repeats them rather than reading the feed's:
an unpaired provider never sees its source's configuration. Set the same
`warehouse` on both when you filter one.

The factory describes the provider and creates one for each session:

<!-- excerpt: stockroom/src/extensions/snapshot.rs#snapshot-factory -->
```rust
pub(crate) struct WarehouseSnapshotFactory;

impl BootstrapFactory for WarehouseSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata::new(WAREHOUSE_SNAPSHOT, &schema())
    }

    /// Records only, no handover position, in the namespace of the source
    /// the provider is connected to.
    fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<BootstrapOutputDescription> {
        Configuration::parse(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }

    /// One provider per session, for the subscriber that asked.
    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> anyhow::Result<PluginBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "the warehouse snapshot keeps no source position"
        );
        let configuration = Configuration::parse(&request.configuration)?;
        Ok(PluginBootstrapProvider::Quiescent(std::sync::Arc::new(
            WarehouseSnapshot {
                subscriber: SubscriberScope::of_request(request, WAREHOUSE_SNAPSHOT)?,
                served: session.served()?.clone(),
                products: session.selects("Product"),
                configuration,
            },
        )))
    }
}
```

`describe` is pure, like a component factory's `declare`: it parses the
configuration and returns the provider's `BootstrapOutputDescription`, which
the graph checks against the receiving input when the bootstrap edge binds:

| Field | Stockroom's answer | Meaning |
|---|---|---|
| `completion` | `Quiescent` | The provider streams records only; it reports no position at which the source's live changes take over |
| `pairing` | `None` | Any source can relay it; a paired provider names the protocol of the one source family it serves |
| `namespace` | `ServedSource` | Its records belong to the source it is connected to, with that source's element IDs and output stream |
| `identity` | `None` | It makes no promise about how element IDs are formed |

`create` runs once for each session, with three arguments the graph fills:

- the `CreateRequest`, whose scope names the subscriber the session is for.
  `SubscriberScope::of_request` captures it, and the provider refuses any
  other subscriber.
- the `BootstrapSession`: the **served source** (the source's component ID and
  stream, from the graph, never from configuration) and the labels the
  subscriber reads. `session.selects("Product")` is false when the query
  reads no `Product` nodes, and the provider then serves nothing.
- the subscriber's source progress, only for a factory whose metadata
  declares it needs one. The warehouse snapshot declares none, so it refuses
  a progress binding.

`create` does no I/O. The provider reads the file when the session asks for
the snapshot:

<!-- excerpt: stockroom/src/extensions/snapshot.rs#snapshot-provider -->
```rust
#[async_trait]
impl QuiescentBootstrapProvider for WarehouseSnapshot {
    fn validate_subscriber_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> anyhow::Result<()> {
        self.subscriber
            .validate(instance_id, graph_id, component_id, WAREHOUSE_SNAPSHOT)
    }

    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        let products = if self.products {
            super::feed::read_products(
                &self.configuration.path,
                self.configuration.warehouse.as_deref(),
            )
            .await?
        } else {
            Default::default()
        };
        // Each product as the feed identifies it: the served source's ID and
        // the SKU, on the source's output stream.
        let namespace = self.served.source.as_str();
        let time = super::feed::read_time()?;
        let envelopes = products
            .values()
            .zip(1..)
            .map(|(product, sequence)| {
                let element = super::feed::product_element(namespace, product, time);
                Ok(GraphChangeCodec::encode_change(
                    SourceChange::Insert { element },
                    self.served.stream.clone(),
                    sequence,
                    None,
                )?)
            })
            .collect::<Vec<anyhow::Result<_>>>();
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(envelopes)),
            watermarks: Vec::new(),
        })
    }

    /// The snapshot is read before it is served, so nothing is left running.
    async fn stop(&self) -> anyhow::Result<()> {
        Ok(())
    }
}
```

A quiescent provider implements `QuiescentBootstrapProvider`: a scope check,
`snapshot` and `stop`. `snapshot` returns a `BootstrapSnapshot`: a stream of
graph-change envelopes on the served source's stream, and watermarks, which
a quiescent provider leaves empty. Each product is built exactly as the feed
builds it (`product_element` in [feed.rs](stockroom/src/extensions/feed.rs)),
so the snapshot's elements have the identity the feed's later changes have.
Like the feed's changes, they carry the time of the read, in Unix epoch
milliseconds. `stop`
finishes the provider's own cleanup; this one reads the file before it
returns the stream, so nothing is left running.

#### Register the provider

A plugin publishes bootstrap factories beside its component factories with
`PluginDefinition::new_with_bootstrap`, as Stockroom's plugin does
([mod.rs](stockroom/src/extensions/mod.rs)):

<!-- excerpt: stockroom/src/extensions/mod.rs#plugin-definition -->
```rust
/// The plugin's definition: its identity, its factories, the record schemas
/// they use, its bootstrap provider, its secret store and its identity
/// provider.
pub(crate) fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    use std::sync::Arc;
    let factories: Vec<Arc<dyn drasi_plugin_sdk::Factory>> = vec![
        Arc::new(WarehouseFeedFactory),
        Arc::new(ReorderNotifierFactory),
        Arc::new(ReorderPriorityFactory),
        Arc::new(StoredPriorityFactory),
        Arc::new(ReorderSummaryFactory),
        Arc::new(ReorderListFactory),
        #[cfg(feature = "persistence")]
        Arc::new(tracked::TrackedNotifierFactory),
    ];
    drasi_plugin_sdk::PluginDefinition::new_with_bootstrap(
        "stockroom-plugins",
        env!("CARGO_PKG_VERSION"),
        factories,
        vec![Arc::new(WarehouseSnapshotFactory)],
        vec![drasi_plugin_sdk::contracts::GraphChangeCodec::schema()],
    )?
    .with_providers(vec![
        drasi_plugin_sdk::ProviderFactory::SecretStore(Arc::new(SecretsFileFactory)),
        drasi_plugin_sdk::ProviderFactory::IdentityProvider(Arc::new(
            identity::WarehouseIdentityFactory,
        )),
    ])
}
```

`with_providers` adds the secret store of
[Chapter 24](#24-write-services-and-providers). The Host SDK wraps each loaded
bootstrap factory in a provider-node factory (`PluginBootstrapNodeFactory`),
and `PluginLibrary::register_factories` registers those beside the library's
component factories, so `stockroom.bootstrap-provider/warehouse-snapshot` is a kind a definition
can name in `bootstrapProviders`. A provider node has one `snapshot` output.
Connect it to a source's `bootstrap` input, as `snapshot.yaml` does, and the
source relays each subscriber's session to it; or connect it directly to one
query or continuous model as its local provider
([Choose where a query's initial data comes from](#choose-where-a-querys-initial-data-comes-from)).

#### Choose the provider's completion

Each session gets its own provider, of one of two kinds, and every hook of each
is required. The **subscriber** is the query or continuous model whose
`bootstrap` input requested the session:

| Provider | Trait | Contract |
|---|---|---|
| Quiescent | `QuiescentBootstrapProvider` | Streams records only: always ready, with no watermarks or completion state. It establishes no handover boundary, so its result is consistent only while writers are quiet |
| Durable | `DurableBootstrapProvider` | Prepares against the subscriber's saved bootstrap state, streams records, reports the handover boundary after which live changes resume, and returns state that the subscriber commits with that boundary |

The warehouse snapshot is quiescent. Nothing lines the file it reads up with
the changes the feed publishes: if the file changes while a subscriber starts,
the subscriber can receive a change its snapshot already held, or miss one the
feed published before the subscriber's live input began. The result is exact
only while the file is not changing, which is the promise its `Quiescent`
completion makes.

A durable provider implements every hook of `DurableBootstrapProvider`:

| Hook | What it does |
|---|---|
| `prepare(state)` | Checks the subscriber's saved progress and handover state and answers `Ready`, `RefreshVolatile` or `ResetRequired` |
| `has_pending_snapshot` | Whether a prepared snapshot is needed even after a completed bootstrap |
| `snapshot(state)` | Records its intent before it touches the external system, then returns the record stream and any watermarks known in advance |
| `complete_snapshot` | The boundaries known only once the stream has closed: the source position live changes resume from |
| `completion_state` | The final handover state, which the subscriber commits atomically with the watermarks |
| `recovery_reader` | The subscriber's progress reader the provider was given, unchanged |
| `stop` | Finishes the provider's own cleanup |

The **watermarks** are the handover boundary: the source positions the snapshot
covers. The subscriber skips any live change within them, so a change is
neither lost nor applied twice.

#### Pair a provider with its source

A durable handover needs a position both the snapshot and the source's live
changes agree on, and only the source knows its own positions. A **paired**
provider is therefore opened by its source, not configured on its own:

- The source factory declares `HostServices::bootstrap_coordination` and
  returns a `SourceBootstrapCoordination` from `Factory::bootstrap_coordination`.
  Its `create_bootstrap_coordinator` builds one
  `PluginSourceBootstrapCoordinator` for the source, without I/O.
- The source's `declare` offers the coordination in its description, as a
  `BootstrapCoordination { protocol, required, catch_up }`: the protocol its
  coordinator implements, and whether only a paired provider may be connected
  (`required`, when the source publishes no live data before its coordinated
  snapshot). It offers it only for configurations that can coordinate, such
  as the SQLite source's `coordinatedSnapshot: true`.
- The bootstrap library's factory is usually
  `PairedBootstrapFactory::new(implementation, protocol)`. It takes no
  configuration and declares a durable completion in the served source's
  namespace; the graph refuses it on any source that offers another protocol.

For each subscriber, the coordinator's `open(query, progress, labels)`
returns a `DurableBootstrapProvider` built from the source's own settings and
connection, with that subscriber's own progress. Nothing the source owns is
repeated in the provider's configuration, so the provider and the source can
never disagree about the database, the tables or the slot. The coordinator
connects with the source's current credentials, and a provider that keeps
state outside the graph, such as a replication slot, names it from the
source's identity so that the source erases it with its own erasing dispose.

Stockroom's feed has no positions to share: it numbers its changes again in
every process. The SQLite source and its paired provider are the reference
implementation of a paired family
([drasi-source-sqlite](../../../components/sources/sqlite/README.md),
[drasi-bootstrap-provider-sqlite](../../../components/bootstrap-providers/sqlite/README.md));
Chapter 11 uses them.

#### Catch up a returning subscriber

A persistent subscriber that stops and returns has a saved position. If its
source keeps history it can read separately, the paired provider can send
exactly the changes after that position instead of a new snapshot: this is
**catch-up**. The source declares `catch_up: true` in its offer, and its
coordinator returns `true` from `catches_up()` and implements
`open_catch_up(query, progress, labels, after)`, where `after` is the
subscriber's saved position:

- The provider's snapshot is the source's own changes after `after`, in the
  source's order, and its completion watermark is the position the read
  reached.
- Its `prepare` returns `ResetRequired` when the source has discarded those
  changes, so only that subscriber resets or fails, as its recovery policy
  says.
- It reads on a session or reader of its own, so the source's live stream and
  its other subscribers are not delayed. The database families read a
  temporary copy of the PostgreSQL slot, a second MySQL binary-log reader,
  the SQL Server change tables or the SQLite journal.

Once a source offers catch-up, a persistent subscriber must reach the paired
provider through the source's `bootstrap` input; a subscriber that takes it any
other way cannot be caught up, and its data edge is refused when it binds.

#### Check the provider against its standard

The warehouse snapshot is a lesson; a production provider states each
setting's change class, refuses configuration keys the graph or its paired
source own, selects by label at selection time, and has tests for each
declaration. The
[bootstrap provider standard](../../../components/bootstrap-providers/STANDARD.md) is the
checklist a production provider meets: its declaration, the binding checks,
pairing, catch-up, watermarks and completion, labels, namespace,
configuration, lifecycle and tests.

**Summary.** A bootstrap provider gives each new subscriber the starting state
it subscribes from, one session at a time. Its pure `describe` declares its
completion, pairing and namespace, which the graph checks when the edge binds,
and `create` builds one provider per session for the subscriber that asked. A
quiescent provider streams records and is exact only while writers are quiet;
a durable provider reports the handover boundary its source resumes from. A
paired provider is opened by its source's coordinator from the source's own
settings, and can catch a returning subscriber up from the source's history.

<a id="24-write-services-and-providers"></a>

### 24. Write services and resource plugins

At the end of this chapter Stockroom runs a service of its own,
`stockroom.service/reorder-summary`, which reports how many reorders it has sent, and
reads the PostgreSQL password of Chapter 9 from its own secret store,
`stockroom.secret-store/secrets-file`. It also publishes an identity provider, which
supplies credentials, and links a state store, which keeps the data that
queries and delivery tracking use; you will test the first and run a query on
the second.

#### Run a service beside the graph

A **service** is a component with no data ports: it reads no input and
publishes no output, and its work is a method of its own, `run`. Use one for
work that belongs to the application's lifecycle but not to its data flow,
such as a status endpoint, a housekeeping task or a report.
[summary.yaml](stockroom/summary.yaml) is the notifier lesson with a service
that counts the reorders in the supplier's file:

```yaml
# The reorder summary service reports how many reorders the supplier's file holds.
version: 1
sources:
  inventory:
    kind: stockroom.source/warehouse-feed
    config:
      path: inventory.json
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    inputs: [inventory]
    config:
      query: >-
        MATCH (p:Product) WHERE p.quantity < p.minimum
        RETURN p.sku AS sku, p.quantity AS quantity
reactions:
  supplier:
    kind: stockroom.reaction/reorder-notifier
    inputs: [low-stock]
    config:
      path: reorders.txt
      onPermanentFailure: stall
services:
  summary:
    kind: stockroom.service/reorder-summary
    config:
      path: reorders.txt
```

A service has no `inputs`; it is wired to nothing. Delete `reorders.txt`,
start the lesson with the original inventory at quantity 8, and lower the
quantity to 3:

```sh
cargo run --locked --features plugins -- definition summary.yaml
```

```text
Reorders sent so far: 0
Ready: running summary.yaml. Ctrl-C stops.
reorder bolts: 3 on hand
Reorders sent so far: 1
```

The service starts with the instance and reports first; the count follows
the notifier's line within the service's two-second interval.

The factory declares the service's role and no ports
([summary.rs](stockroom/src/extensions/summary.rs)):

<!-- excerpt: stockroom/src/extensions/summary.rs#summary-factory -->
```rust
pub(crate) struct ReorderSummaryFactory;

impl Factory for ReorderSummaryFactory {
    /// A service has no data ports. It can take credentials from an
    /// identity provider, when its definition names one.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata {
            role: ComponentRole::Service,
            ports: Vec::new(),
            ..FactoryMetadata::source(REORDER_SUMMARY, &schema())
        }
        .with_capabilities(Capabilities {
            services: HostServices {
                credentials: true,
                ..HostServices::default()
            },
            ..Capabilities::default()
        })
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// It keeps nothing and publishes nothing, so it claims nothing.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Configuration::parse(&request.request.configuration)?;
        Ok(request.declaration())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let summary = ReorderSummary {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(&request.configuration)?,
            credentials: services.credentials,
            reported: None,
            running: false,
        };
        Ok(Component::Service(Box::new(summary)).into())
    }
}
```

The SDK has constructors for the data roles only, so the metadata takes a
source's defaults and replaces its role and ports. The rest is a factory like
any other: a schema with change marks (`path` and `intervalMs` are both
`runtime`), a pure `declare` that parses the configuration and claims
nothing, and a `create` that only builds the object.

The service's work is `run`:

<!-- excerpt: stockroom/src/extensions/summary.rs#summary-run -->
```rust
#[async_trait]
impl PluginService for ReorderSummary {
    /// Runs until the graph stops it; the graph drops this future at a pause
    /// or stop and calls `run` again when the service resumes or restarts.
    async fn run(&mut self) -> anyhow::Result<()> {
        if let (Some(service), None) = (&self.credentials, self.reported) {
            let request = CredentialRequest::new().with("hostname", "warehouse.internal");
            let (username, _token) = service.request(request).await?.try_into_auth_pair()?;
            println!("Reporting to warehouse.internal as {username}.");
        }
        loop {
            let text = tokio::fs::read_to_string(&self.configuration.path)
                .await
                .unwrap_or_default();
            let count = text
                .lines()
                .filter(|line| line.starts_with("reorder"))
                .count();
            if self.reported != Some(count) {
                println!("Reorders sent so far: {count}");
                self.reported = Some(count);
            }
            tokio::time::sleep(Duration::from_millis(self.configuration.interval_ms)).await;
        }
    }
}
```

The graph runs `run` in a task it owns, from the start of an activation. It
drops the future when it pauses or stops the service, and runs `run` again
when the service resumes or starts again. So keep what must survive in the
object, as the summary keeps the count it last reported, and never rely on
code after an `.await` in `run` to clean up. A service that owns workers or
connections of its own pauses and stops them in its hooks
([Keep background work owned](#keep-background-work-owned)); one that cannot
hold its connections while paused returns `unsupported` from `pause`. When
`run` returns `Ok`, the service's work is finished; an error fails the
component, as any component's processing error does. The first lines of `run`
use credentials when the service's definition names an identity provider;
[Write an identity provider](#write-an-identity-provider) runs it with one.

**Try it.** Add `intervalMs: 50` under the service's `config` and run the
lesson. Stockroom exits before it starts anything:

```text
Stockroom: invalid graph definition: services.summary.config.intervalMs: configuration field intervalMs is below its minimum
```

The schema's `minimum(100)` is checked when the definition is compiled. Remove
the line afterwards.

<a id="know-what-a-provider-is"></a>

#### Know the resource roles

A **resource plugin** supplies a state store, secret store or identity
provider rather than a graph component. It has no data ports or component
lifecycle hooks. The host constructs and owns it; secret stores and identity
providers also have `open` and `close` hooks around requests.

| Resource role | Factory trait | Resource trait | What components get from it |
|---|---|---|---|
| `secretStore` | `SecretStoreFactory` | `SecretStore::get_secret(name)` returns a `SecretValue` | The values of `${secret:…}` references in their configuration |
| `identityProvider` | `IdentityProviderFactory` | `IdentityProvider::get_credentials(&CredentialRequest)` returns `Credentials` | Credentials at start, or on request ([Supply credentials to a component](#supply-credentials-to-a-component)) |
| `stateStore` | `StateStoreFactory` (the SDK's `state-stores` feature) | `drasi_core::graph::StateStore` | The stores that keep their indexes, results and delivery progress |

Each factory publishes a `ProviderFactoryMetadata`: its kind, its resource role,
its configuration version and schema, and its kind's capability lists. A
factory's `validate` is pure and its `create` builds the resource from its
configuration alone; readiness I/O for a secret store or identity provider belongs in `open` and
cleanup in its `close`. A failed request is a `ProviderError` with a reason,
`notFound`, `denied`, `invalid` or `unavailable`; only `unavailable` is
retried, and the message never contains secret material. The host runs
requests concurrently up to the factory's `max_concurrency` and bounds each
one by a deadline; the [provider limits](../../../docs/reference/plugin-interface.md#service-and-provider-limits) give both.

#### Write a secret store

Stockroom's secret store reads `NAME=value` lines from a file
([secrets.rs](stockroom/src/extensions/secrets.rs)):

<!-- excerpt: stockroom/src/extensions/secrets.rs#secrets-factory -->
```rust
pub(crate) struct SecretsFileFactory;

impl SecretStoreFactory for SecretsFileFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        use drasi_plugin_sdk::config::{Field, Schema, ValueType::String};
        let schema = Schema::new([Field::new(
            "path",
            String,
            true,
            "A file of `NAME=value` lines, read at every request.",
        )
        // The store holds no data of its own: a new file only rebuilds it.
        .change(ChangeClass::Runtime)]);
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(SECRETS_FILE),
            ResourceRole::SecretStore,
            1,
            &schema,
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Secrets)),
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        path(request).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(SecretsFile {
            path: path(request)?,
        }))
    }
}

fn path(request: &ProviderCreateRequest) -> anyhow::Result<std::string::String> {
    let path = request.configuration["path"].as_str().unwrap_or_default();
    ConfigurationRefusal::ensure(!path.is_empty(), "path", "path must not be empty")?;
    Ok(path.to_owned())
}
```

`ProviderFactoryMetadata::new` takes the kind's implementation identity, the
resource role, the configuration version and the schema. The kind lists say that
every store of this kind provides `secrets`, which the graph requires of a
store that resolves references. `path` is marked `runtime`: the store keeps
nothing of its own, so a new file only builds it again. `validate` refuses an
empty path with the same `ConfigurationRefusal` a component factory uses.

The store itself:

<!-- excerpt: stockroom/src/extensions/secrets.rs#secrets-store -->
```rust
#[async_trait]
impl SecretStore for SecretsFile {
    /// Fails the store's construction when the file cannot be read, without
    /// quoting it.
    async fn open(&self) -> anyhow::Result<()> {
        self.read().await?;
        Ok(())
    }

    /// Reads the file again, so a changed value is used from the next
    /// request; the host caches nothing.
    async fn get_secret(&self, name: &str) -> Result<SecretValue, ProviderError> {
        let text = self.read().await?;
        let value = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim() == name)
            .map(|(_, value)| value.trim())
            .ok_or_else(|| ProviderError::not_found(format!("no secret {name} in the file")))?;
        SecretValue::new(value)
    }
}

impl SecretsFile {
    async fn read(&self) -> Result<std::string::String, ProviderError> {
        tokio::fs::read_to_string(&self.path)
            .await
            .map_err(|error| {
                // Retryable: the file may appear or become readable.
                ProviderError::unavailable(format!("cannot read {}: {}", self.path, error.kind()))
            })
    }
}
```

`open` runs once, before any request, and fails the store's construction when
the file cannot be read. `get_secret` reads the file again on every request:
the host caches nothing, so a value changed in the file is used the next time
a component is built. A `SecretValue` never prints its value; it and the
secret's name have [size limits](../../../docs/reference/plugin-interface.md#service-and-provider-limits).
There is no call that lists secrets. A secret store's own configuration may
use only environment references (`${env:NAME}`), so a store never depends on
another store.

The store is published with `with_providers` in the plugin definition of
[Chapter 23](#register-the-provider). A definition names a provider kind only
when the builder has a provider registry that holds it
([connect.rs](stockroom/src/connect.rs)):

<!-- excerpt: stockroom/src/connect.rs#provider-plugins -->
```rust
/// The plugins whose resources a definition can name: Stockroom's secret
/// store and identity provider and, with `persistence`, the RocksDB store and
/// Stockroom's own state store.
fn provider_plugins(stockroom: Arc<PluginLibrary>) -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(stockroom)?;
    #[cfg(feature = "persistence")]
    for plugin in [
        drasi_state_store_rocksdb::provider::plugin()?,
        crate::ledger::ledger_plugin(drasi_state_store_rocksdb::RocksDbMemoryBudget::default())?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    Ok(plugins)
}
```

`PluginRegistry::register_plugin` registers a plugin's providers beside its
factories. The builder of Chapter 9 passes
`plugins.provider_registry()?.definition_registry()?` to
`with_provider_registry`, and `HostManagementResources::new(&plugins, …)`
resolves the stores a definition declares from the same registry.

#### Try it: read the database password from a secret store

[secrets.yaml](stockroom/secrets.yaml) is Chapter 9's `connect.yaml` with a
secret store and a password. It declares the store:

```yaml
secretStores:
  stockroom-secrets:
    kind: stockroom.secret-store/secrets-file
    config:
      path: secrets.env
```

and both the source and the snapshot provider take
`password: ${secret:inventory-password}`. The definition has one secret
store, so the reference needs no store name; the PostgreSQL plugins mark
`password` secret, so a literal there is refused.

1. Start PostgreSQL as in Chapter 9, this time with a password instead of
   trusting every connection:

   ```sh
   podman run --rm -d --name stockroom-postgres -p 5433:5432 -e POSTGRES_PASSWORD=stockroom-secret -e POSTGRES_DB=stockroom docker.io/library/postgres:16-alpine -c wal_level=logical
   until podman exec stockroom-postgres pg_isready -q -h 127.0.0.1 -U postgres; do sleep 1; done
   ```

   Then create the `Product` table and the publication with the commands of
   [step 2 of Chapter 9](#try-it-follow-a-postgresql-table).

2. Write the secret file and start the webhook receiver in a second terminal
   with `python3 webhook_receiver.py`:

   ```sh
   echo 'inventory-password=stockroom-secret' > secrets.env
   ```

3. Run the definition, wait for `Ready: running secrets.yaml. Ctrl-C stops.`,
   and lower the stock:

   ```sh
   cargo run --locked --features plugins -- definition secrets.yaml
   ```

   ```sh
   podman exec stockroom-postgres psql -U postgres -d stockroom -c "UPDATE \"Product\" SET quantity = 3 WHERE sku = 'bolts'"
   ```

   The receiver prints the query's `ADD`, as in Chapter 9.

4. Stop Stockroom, rename the secret in `secrets.env` to `other`, and run it
   again. It exits without starting anything, and the error names the store
   and the secret but no value:

   ```text
   Stockroom: components: c1c82188-db9a-8778-9a0b-db378ca5e621: secret store secret-store/stockroom-secrets could not resolve inventory-password: notFound
   ```

   The component ID is the source's predictable ID; the snapshot provider
   reports the same error. With a wrong password instead, the database refuses
   the login, and the error is PostgreSQL's
   `password authentication failed for user "postgres"`.

When you have finished, remove the container with
`podman stop stockroom-postgres`. The starter's `.gitignore` keeps
`secrets.env` out of version control.

#### Write an identity provider

An identity provider answers credential requests. A request is a
`CredentialRequest`, a [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits) set of properties. A component sends its destination's `hostname` and `port`, a
`scope`, a `resource` or a `username`, and the identity entry's fixed context
overrides what the component sends. Validate that destination before
returning its credential. Stockroom's plugin publishes
`stockroom.identity-provider/warehouse-identity`
([identity.rs](stockroom/src/extensions/identity.rs)) beside its secret store:

<!-- excerpt: stockroom/src/extensions/identity.rs#identity-provider -->
```rust
struct WarehouseIdentity {
    token: String,
}

#[async_trait]
impl IdentityProvider for WarehouseIdentity {
    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> std::result::Result<Credentials, ProviderError> {
        if request.get("hostname") != Some("warehouse.internal") {
            return Err(ProviderError::denied("unexpected credential destination"));
        }
        Ok(Credentials::Token {
            username: "stockroom".into(),
            token: self.token.clone(),
            expires_at_ms: None,
        })
    }
}

pub(crate) struct WarehouseIdentityFactory;

impl IdentityProviderFactory for WarehouseIdentityFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        let token = Field::new("token", ValueType::String, true, "The warehouse API token.");
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(WAREHOUSE_IDENTITY),
            ResourceRole::IdentityProvider,
            1,
            &Schema::new([token.secret()]),
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Identity)),
        )
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>> {
        let token = request.configuration["token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing warehouse token"))?;
        Ok(Arc::new(WarehouseIdentity {
            token: token.into(),
        }))
    }
}
```

`Credentials` is a username and password, a token with an optional expiry, or
a certificate and key; `Debug` never shows any of them. The kind lists say
that every provider of this kind provides `identity`. The host caches nothing,
so every request reaches the provider: a provider that issues expiring tokens
owns their cache and their renewal. `open` and `close` are optional, as for a
secret store. [Resolve credentials and secrets explicitly](#resolve-credentials-and-secrets-explicitly)
constructs this provider as a host instance whose token comes from a secret
store.

**Try it.** The conformance kit drives an identity provider through the same
interface a loaded library uses ([Chapter 25](#test-a-plugin-with-the-conformance-kit)).
Run Stockroom's identity test:

```sh
cargo test --locked --features plugins identity_conformance
```

It asks for credentials for `warehouse.internal` and checks that the token
never appears in their `Debug` output, that an oversized request is refused,
and that a closed provider refuses further requests. Change the hostname in
the request in [conformance.rs](stockroom/src/extensions/conformance.rs) to
another host: the test fails with `unexpected credential destination`, the
provider's refusal. Restore it.

A component takes credentials from an identity provider through the
`credentials` host service. The summary service's factory declares it in
`Capabilities::services` (`HostServices { credentials: true, .. }`), and
`create` keeps `ServiceBindings::credentials`, which holds a
`CredentialService` when the service's definition names an identity and
nothing otherwise. At its first `run` the service asks for credentials for
`warehouse.internal`, the code shown in
[Run a service beside the graph](#run-a-service-beside-the-graph).
[identity.yaml](stockroom/identity.yaml) is `summary.yaml` with Stockroom's
secret store and the warehouse identity, whose token comes from the store:

```yaml
secretStores:
  stockroom-secrets:
    kind: stockroom.secret-store/secrets-file
    config:
      path: secrets.env
identityProviders:
  warehouse:
    kind: stockroom.identity-provider/warehouse-identity
    config:
      token: ${secret:warehouse-token}
```

and names it on the service:

```yaml
services:
  summary:
    kind: stockroom.service/reorder-summary
    identity: warehouse
    config:
      path: reorders.txt
```

**Try it.** Add the token to `secrets.env`, delete `reorders.txt`, and run the
definition:

```sh
echo 'warehouse-token=stockroom-token' >> secrets.env
cargo run --locked --features plugins -- definition identity.yaml
```

```text
Reporting to warehouse.internal as stockroom.
Reorders sent so far: 0
Ready: running identity.yaml. Ctrl-C stops.
```

The service received the provider's credentials, built from a token that only
the secret store holds; nothing printed the token. `summary.yaml`, without an
identity, prints no `Reporting` line.

#### Write a state store

The stores a definition declares under `stateStores` keep the
indexes and results of queries and stateful continuous models,
and the delivery progress of delivery reactions. State stores are linked
into the host, never loaded from a library: the factory trait needs the SDK's
`state-stores` feature, which links `drasi-core`, and the library export refuses
it. Because the host constructs the factory, it can hold host objects, such as
a memory budget shared by every store it creates.

A factory publishes the same metadata as other providers, and adds a pure
`declare` that says what a store of a given configuration provides.
Stockroom's `stockroom.state-store/ledger`
([ledger.rs](stockroom/src/ledger.rs)) keeps RocksDB stores:

<!-- excerpt: stockroom/src/ledger.rs#state-store-factory -->
```rust
/// `stockroom.state-store/ledger`: RocksDB stores under the host's storage
/// directory, sharing one memory budget.
struct LedgerStateStoreFactory {
    budget: RocksDbMemoryBudget,
}

#[async_trait]
impl StateStoreFactory for LedgerStateStoreFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        let path = Field::new(
            "path",
            ValueType::String,
            true,
            "The store's directory, relative to the host's storage directory.",
        )
        // DrasiLib fills it for a `temporary` store.
        .location();
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation("stockroom.state-store/ledger"),
            ResourceRole::StateStore,
            1,
            &Schema::new([path]),
        )
        .with_kind_capabilities(
            KindCapabilities::state_store()
                .with_may_require(Claim::component(Capability::TemporaryStorage)),
        )
    }

    /// A store's committed data survives a process restart.
    fn declare(&self, configuration: &serde_json::Value) -> anyhow::Result<Vec<Claim>> {
        ConfigurationRefusal::ensure(
            configuration["path"]
                .as_str()
                .is_some_and(|path| !path.is_empty()),
            "path",
            "path must not be empty",
        )?;
        Ok(vec![Claim::component(Capability::Persistence)])
    }

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let path = request.request.configuration["path"]
            .as_str()
            .context("path")?;
        let root = request.storage_root.clone().unwrap_or_default();
        Ok(Arc::new(RocksDbGraphStateStore::new(
            root.join(path),
            RocksIndexOptions::new(false, false, self.budget.clone()),
        )))
    }
}

pub(crate) fn ledger_plugin(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        "stockroom-state-stores",
        "0.1.0",
        vec![ProviderFactory::StateStore(Arc::new(LedgerStateStoreFactory { budget }))],
    )
}
```

`declare` is asked when a definition is checked, before the store exists, so
it builds, opens and connects nothing. `KindCapabilities::state_store()` declares
`indexedState` and `keyValueState`: the indexed and key-value services
every state store provides. `persistence` is conditional: a store provides
it exactly when its committed data survives a process restart. Components
that keep state across a restart require it of their store. The claim must
lie within the kind's lists, here `may_provide`.

The Host requires `indexedState` from `processing`, and `keyValueState` from
`state`, `source_progress`, `input_progress` and `delivery`. For example, the
query uses indexed processing; delivery tracking uses a key-value ledger.
Handled reactions and eligible stateless continuous models also get an
optional `input_progress` slot: binding it selects their checkpoint store.
Declare the SDK services rather than duplicating these requirements; the
Host adds them. A temporary store keeps both
storage services but not `persistence`. DrasiLib fills the setting the schema
marks with `location()` with a new
directory under the instance's temporary directory. `create` receives the
host's storage directory for the store, when it has one, in `storage_root`.

The [capability reference](../../../docs/reference/capabilities.md) explains
the other storage slots and the refusals you see when a requirement is missing.

The store itself implements `drasi_core::graph::StateStore`:

| Method | Contract |
|---|---|
| `create_indexes(graph_id, component_id)` | Builds one component's isolated `IndexBundle` in that graph's scope; the component owns it exclusively |
| `durability()` | Which failures committed data survives. It must agree with the factory's `declare`: a store that declares `persistence` survives a process restart |
| `inventory()` | Lists the owners the store holds data for, as `StorageOwner`s (the graph scope and the component ID), plus any partition whose owner it cannot tell; `StoreInventory::Unlisted` when it cannot list them |
| `erase_owner(owner)` | Erases everything one owner holds. Idempotent: an absent owner is already erased. Refuses an owner whose data is open in this process |

DrasiLib uses the last two to prune data that no component owns
([Prune data no component owns](#prune-data-no-component-owns)): it lists
each persistent store, and erases only owners its own records say this
instance created and that are absent from its configuration, so another instance's
data in a shared store is never touched. A store that cannot list its owners
returns `Unlisted`, and nothing in it is pruned. A partition the store cannot
map to an owner is reported in `unmapped` and never erased.

This sketch keeps each owner's indexes in a directory of its own, so it can
list and erase them:

<!-- illustration: state-owner-inventory -->
```rust
use drasi_core::graph::{
    IndexBundle, StateStore, StorageDurability, StorageOwner, StoreInventory,
};
use drasi_core::interface::IndexError;
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use std::{collections::BTreeSet, path::PathBuf, sync::Mutex};

/// Keeps each owner's indexes in `<root>/<scope>/<owner>`.
struct OwnerDirectories {
    root: PathBuf,
    budget: RocksDbMemoryBudget,
    /// The owners this process has opened; their files are in use.
    opened: Mutex<BTreeSet<StorageOwner>>,
}

fn failed(message: &str) -> IndexError {
    IndexError::other(std::io::Error::other(message.to_owned()))
}

#[async_trait]
impl StateStore for OwnerDirectories {
    async fn create_indexes(
        &self,
        graph_id: &str,
        component_id: &drasi_lib::ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError> {
        let owner = StorageOwner {
            scope: graph_id.to_owned(),
            owner: component_id.clone(),
        };
        self.opened
            .lock()
            .map_err(|_| failed("owner records poisoned"))?
            .insert(owner);
        let directory = self.root.join(graph_id).join(component_id.as_str());
        let options = RocksIndexOptions::new(false, false, self.budget.clone());
        RocksDbGraphStateStore::new(directory, options)
            .create_indexes(graph_id, component_id)
            .await
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }

    /// Every `<scope>/<owner>` directory; one whose name is not a component
    /// ID is reported, never erased.
    async fn inventory(&self) -> std::result::Result<StoreInventory, IndexError> {
        let (mut owners, mut unmapped) = (Vec::new(), Vec::new());
        let mut scopes = match tokio::fs::read_dir(&self.root).await {
            Ok(scopes) => scopes,
            // No root yet: the store holds nothing.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoreInventory::Listed { owners, unmapped });
            }
            // The store cannot tell what it holds, so nothing may be pruned.
            Err(_) => return Ok(StoreInventory::Unlisted),
        };
        while let Some(scope) = scopes.next_entry().await.map_err(IndexError::other)? {
            let scope_name = scope.file_name().to_string_lossy().into_owned();
            let mut entries = tokio::fs::read_dir(scope.path())
                .await
                .map_err(IndexError::other)?;
            while let Some(entry) = entries.next_entry().await.map_err(IndexError::other)? {
                let name = entry.file_name().to_string_lossy().into_owned();
                match drasi_lib::ComponentId::try_new(name.as_str()) {
                    Ok(owner) => owners.push(StorageOwner {
                        scope: scope_name.clone(),
                        owner,
                    }),
                    Err(_) => unmapped.push(format!("{scope_name}/{name}")),
                }
            }
        }
        Ok(StoreInventory::Listed { owners, unmapped })
    }

    /// Idempotent, and refused for an owner whose files this process holds.
    async fn erase_owner(&self, owner: &StorageOwner) -> std::result::Result<(), IndexError> {
        if self
            .opened
            .lock()
            .map_err(|_| failed("owner records poisoned"))?
            .contains(owner)
        {
            return Err(failed("the owner's indexes are open in this process"));
        }
        let directory = self.root.join(&owner.scope).join(owner.owner.as_str());
        match tokio::fs::remove_dir_all(directory).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(IndexError::other(error))
            }
            _ => Ok(()),
        }
    }
}
```

It delegates the indexes themselves to the RocksDB state store; a production
provider also validates and hashes the scope and owner names it turns into
paths, as `drasi.state-store/rocksdb` does
([provider.rs](../../../components/state-stores/rocksdb/src/provider.rs)).
Stockroom links its state store's plugin beside the RocksDB one in
`provider_plugins` ([Write a secret store](#write-a-secret-store) shows the
function), and a definition then names its kind under `stateStores`.

**Try it.** This step needs the `persistence` feature. In
[current.yaml](stockroom/current.yaml), the reorder list of Chapter 21, change
the store's kind from `drasi.state-store/rocksdb` to `stockroom.state-store/ledger`,
delete `state/shelf`, and repeat that lesson:

```sh
cargo run --locked --features plugins,persistence -- definition current.yaml
```

The query now keeps its results in Stockroom's own store, and the reorder list
is restored from it after a restart exactly as before. Restore the file
afterwards.

#### Check services and providers against their standards

Each kind has its checklist:

- the [service standard](../../../components/services/STANDARD.md): role and
  ports, `run`, lifecycle, configuration and tests;
- the [secret store standard](../../../components/secret_stores/STANDARD.md);
- the [identity provider standard](../../../components/identity-providers/STANDARD.md);
- the [state store standard](../../../components/state-stores/STANDARD.md):
  declaration, durability, owner inventory and erasure, location and tests.

**Summary.** A service is a component with no data ports whose work is `run`;
the graph drops `run` at a pause or stop and runs it again afterwards, so the
service keeps what matters in its object. Resource plugins supply services,
not components: a secret store resolves `${secret:…}` references, an identity
provider answers credential requests, and a state store keeps the data
components use. Each publishes its kind, role, schema and capability lists,
builds from configuration alone and does its I/O in `open`. A state store
also declares `persistence` exactly when its data survives a restart, and lists
and erases the owners it holds data for, so DrasiLib can prune what no
component owns.

### 25. Test, package, sign and publish a plugin

At the end of this chapter Stockroom's reorder notifier, secret store and
identity provider pass the plugin SDK's conformance kit, and Stockroom loads
its own plugin from a library built from the starter's `plugin/` crate. You will know how a plugin
becomes a library that a host can trust: built as a release artefact,
published to an OCI registry with a cosign signature, and verified by the host
before it is loaded.

#### Test a plugin with the conformance kit

The plugin SDK's conformance kit drives a source or reaction factory through the
lifecycle scenarios that every production component must pass, and a secret
store or identity provider through the scenarios every provider must pass.
Enable the SDK's `test-support` feature in the plugin's development
dependencies, as the starter's `Cargo.toml` does, and build a suite from
`drasi_plugin_sdk::testing`:

- `SourceConformance::new(&factory, id)` tests a source. Its `SourceProbe`
  offers one event through the source's external interface (`offer`).
- `ReactionConformance::new(&factory, id, inputs)` tests a reaction. Its `ReactionProbe`
  builds inputs (`input`), waits for deliveries (`expect_delivered`) and, when
  it can, makes the destination fail (`set_available`).

`id` is the component UUID as a string, and `inputs` are the input bindings
that the reaction is constructed with. Stockroom's probe for the notifier
builds a low-stock result row and watches the supplier's file
([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#conformance-probe -->
```rust
/// Builds the notifier's input and watches, or breaks, its order file.
struct SupplierFile {
    path: PathBuf,
}

#[async_trait::async_trait]
impl ReactionProbe for SupplierFile {
    /// One low-stock result row, as the query publishes it.
    fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> {
        let mut properties = ElementPropertyMap::new();
        properties.insert("sku", ElementValue::String(Arc::from("bolts")));
        properties.insert("quantity", ElementValue::Integer(3));
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(QUERY, "bolts"),
                labels: Arc::from([Arc::from("Result")]),
                effective_from: sequence,
            },
            properties,
        };
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope: GraphChangeCodec::encode_changes(
                &[SourceChange::Insert { element }],
                stream()?,
                sequence,
                None,
            )?,
        })
    }

    async fn expect_delivered(&self, _configuration: &Value, count: usize) -> anyhow::Result<()> {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        anyhow::ensure!(text.lines().count() >= count, "the file holds {text:?}");
        Ok(())
    }

    /// A read-only file is the unavailable supplier of Chapter 21.
    async fn set_available(&self, available: bool) -> anyhow::Result<bool> {
        if !self.path.exists() {
            std::fs::write(&self.path, "")?;
        }
        let mode = if available { 0o644 } else { 0o444 };
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(mode))?;
        Ok(true)
    }
}
```

A read-only file is the unavailable supplier of
[Chapter 21](#handle-each-change-and-classify-its-failures), so the kit can
check that the notifier's failure is transient and that the same input
succeeds once the file is writable. Each scenario is a method of the suite:

<!-- excerpt: stockroom/src/extensions/conformance.rs#conformance-suite -->
```rust
#[tokio::test(flavor = "current_thread")]
async fn notifier_lifecycle_current_thread() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    suite()?.lifecycle(configuration, &probe).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notifier_lifecycle_multi_thread() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    suite()?.lifecycle(configuration, &probe).await
}

#[tokio::test(flavor = "current_thread")]
async fn notifier_retries_and_disposes() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    let suite = suite()?;
    suite
        .retry_after_failure(configuration.clone(), &probe)
        .await?;
    suite.dispose_matrix(configuration.clone()).await?;
    suite.configuration_round_trip(&[
        configuration.clone(),
        json!({"path": "orders.txt", "onPermanentFailure": "skip"}),
    ])?;
    // Both settings only rebuild the notifier: it keeps no state.
    suite.change_matrix(
        &configuration,
        &[
            (
                json!({"path": "other.txt"}),
                Some(FingerprintChange::Runtime),
            ),
            (json!({"path": "", "x": 1}), None),
        ],
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_file_passes_secret_store_conformance() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("secrets.env");
    std::fs::write(&path, "inventory-password=stockroom-secret\n")?;
    secret_store_conformance(
        super::plugin()?,
        super::secrets::SECRETS_FILE,
        json!({"path": path}),
        &[("inventory-password", Some("stockroom-secret")), ("absent", None)],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warehouse_identity_passes_identity_conformance() -> anyhow::Result<()> {
    let request = drasi_plugin_sdk::CredentialRequest::new().with("hostname", "warehouse.internal");
    let credentials = identity_conformance(
        super::plugin()?,
        super::identity::WAREHOUSE_IDENTITY,
        json!({"token": "stockroom-token"}),
        request,
    )
    .await?;
    let (username, _token) = credentials.try_into_auth_pair()?;
    anyhow::ensure!(username == "stockroom", "unexpected user {username}");
    Ok(())
}
```

| Scenario | Checks |
|---|---|
| `lifecycle` | Start, a repeated start, a pause that gates new work or returns `unsupported`, Drain and Abort stops, a refused input while stopped, restart and disposal |
| `cancelled_start` (sources) | A start cancelled before it runs leaves nothing running |
| `retry_after_failure` (reactions) | A failed input is a transient failure, and a later attempt delivers it without a restart |
| `erase` and `dispose_matrix` | Erasing disposal succeeds twice; every dispose reason, with each intent it permits, ends a fresh object |
| `dispose_after_failed_initialize` | Disposal ends an object whose initialization failed |
| `configuration_round_trip` | `configuration()` reproduces the constructed configuration, published defaults agree, and keys are lowerCamelCase |
| `change_matrix` | The class (state, runtime or neither) the declared fingerprints give each proposed change; `None` expects the factory to refuse the configuration |
| `apply` | In-place and restart updates of a running component |

`erase` requires a factory that declares `Capabilities::erases_owned_state`;
the notifier owns nothing outside the graph, so `dispose_matrix` covers its
disposal. `secret_store_conformance` opens the store through the same
providers interface a loaded library uses and checks the present and missing
secrets you list, the bounds, redaction, the declared concurrency and close;
`identity_conformance` does the same for an identity provider. Run the suites:

```sh
cargo test --locked --features plugins conformance
```

```text
test extensions::conformance::warehouse_identity_passes_identity_conformance ... ok
test extensions::conformance::secrets_file_passes_secret_store_conformance ... ok
test extensions::conformance::notifier_lifecycle_current_thread ... ok
test extensions::conformance::notifier_retries_and_disposes ... ok
test extensions::conformance::notifier_lifecycle_multi_thread ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 28 filtered out; finished in 0.02s
```

The order of the lines and the counts of filtered tests vary.

**Try it.** In [notifier.rs](stockroom/src/extensions/notifier.rs), delete the
check at the top of `start` that refuses a second start, and run the suites
again. Both lifecycle tests fail with
`Error: a second start must be refused while running`: a linked component
refuses a start it is already in. Restore the check.

Run the suites on both Tokio runtime flavors, as Stockroom does. To test the
built library through the C ABI, enable the Host SDK's `test-support` feature,
load the factory with
`drasi_host_sdk::plugins::conformance::LoadedTarget::load(path, "<implementation>")`,
and pass the target to `SourceConformance::with_target` or
`ReactionConformance::with_target`. A loaded library acknowledges a repeated,
completed transition, such as a second start, instead of refusing it, so that
a host can retry after a lost reply; the kit checks that the component still
works afterwards. `apply` requires the linked factory.

The kit constructs components without host services, so it exercises a
factory's standalone path. Test services, the external system, security
boundaries and every recovery claim separately. There is no kit for
continuous models, bootstrap providers, services or state stores; their
standards list what their tests cover
([continuous model](../../../components/continuous-models/STANDARD.md#tests),
[bootstrap provider](../../../components/bootstrap-providers/STANDARD.md#tests),
[service](../../../components/services/STANDARD.md#tests),
[state store](../../../components/state-stores/STANDARD.md#tests)). The
[source](../../../components/sources/STANDARD.md#tests)
and [reaction](../../../components/reactions/STANDARD.md#tests)
standards show complete suites.

#### Export and version the library

Stockroom links its plugin into its own binary. A plugin that other hosts
load is its own crate, built as a dynamic library. The starter's `plugin/`
directory is that crate for Stockroom's plugin
([plugin/src/lib.rs](stockroom/plugin/src/lib.rs)):

<!-- excerpt: stockroom/plugin/src/lib.rs#plugin-library -->
```rust
#[path = "../../src/extensions/mod.rs"]
mod extensions;

/// The plugin's definition, the same one Stockroom links.
pub fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    extensions::plugin()
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
```

The crate compiles the modules of `src/extensions/`, so the program and the
library share one copy of the source; a plugin written as its own crate keeps
its modules in it. Its `plugin()` returns the definition of
[mod.rs](stockroom/src/extensions/mod.rs), and `export_plugin!(plugin())`
exports the library's entry points. The export is gated behind the crate's
`dynamic-plugin` feature, so that a host that links the crate does not export
duplicate symbols. The definition is built once, when the host first reads the
library's metadata, and the host refuses the library if:

- a factory declares host services that contradict each other;
- a factory declares update planning, activation credentials or bootstrap
  coordination without returning the matching implementation, or returns one
  that it does not declare;
- `configuration()` leaves a field undescribed;
- metadata breaks a role rule, for example by declaring the bootstrap ports
  that the host adds, or management without a pause or stop update mode.

These factory-level mismatches therefore fail when the library loads. A
component's own handlers and readers are checked when it is constructed.
State store factories are never exported: the export refuses a definition
that publishes one, so link them into the host.

The package needs both library crate types and explicit plugin metadata
([plugin/Cargo.toml](stockroom/plugin/Cargo.toml)):

```toml
[lib]
crate-type = ["lib", "cdylib"]

[features]
# Exports the plugin's C ABI entry points; a host that links the crate leaves it off.
dynamic-plugin = []

[package.metadata.drasi-plugin]
abi-version = "0.1.0" # the value of drasi_plugin_abi::ABI_VERSION
name = "stockroom-plugins"
```

Set `abi-version` to the value of `ABI_VERSION` in
[`drasi-plugin-abi`](../../../components/plugin-abi/src/lib.rs),
never to the package version. The export macro embeds the same value in the
binary, so build and registry tools can identify a library's ABI without
loading it. Until the ABI reaches 1.0, a host loads only a library whose ABI
major and minor versions equal its own. The version alone does not prove that
the host and the library agree on every data definition, so build them from the
same source revision. Optional interfaces travel in separately versioned
extension tables, and a host rejects a malformed extension rather than falling
back to another interface. `name` names the artefact in a registry: lowercase
letters, digits and `-`.

Choose a package name to match what the plugin publishes. A package named
`drasi-<role>-<name>` may publish kinds only of that role; for example,
`drasi-bootstrap-provider-http` publishes `drasi.bootstrap-provider/http`.
Its metadata `name` is `bootstrap-provider-http`. Stockroom publishes several
roles, so its package and published name are both `stockroom-plugins`.
The mock plugin also combines roles: its package is `drasi-mock`, its
published name is `mock`, and its crate is `drasi_mock`
([source](../../../components/mock/README.md)).

**Try it.** From your Stockroom copy, build the library, then run Chapter 21's
notifier lesson with the library in place of the linked plugin:

```sh
cargo build --locked --manifest-path plugin/Cargo.toml --features dynamic-plugin
cargo run --locked --features plugins -- definition notify.yaml --library plugin/target/debug
```

```text
Loaded Stockroom's plugin from plugin/target/debug/libstockroom_plugins.dylib.
Ready: running notify.yaml. Ctrl-C stops.
```

On Linux the file is `libstockroom_plugins.so`; if you set `CARGO_TARGET_DIR`,
pass its `debug` directory instead. Lower the quantity to 3 and save, then
restock. Stockroom prints `reorder bolts: 3 on hand` and `cancel reorder bolts`,
as in Chapter 21, from code it loaded through the plugin ABI. `--library`
makes `stockroom_plugin` load the file instead of using the linked definition:

<!-- excerpt: stockroom/src/connect.rs#load-stockroom-plugin -->
```rust
/// Stockroom's own plugin: linked into the program, or, given the directory
/// `library`, the library built from `plugin/` and loaded from there.
fn stockroom_plugin(library: Option<&Path>) -> anyhow::Result<Arc<PluginLibrary>> {
    let Some(directory) = library else {
        return Ok(PluginLibrary::from_definition(crate::extensions::plugin()?)?);
    };
    let path = directory.join(format!(
        "{}stockroom_plugins{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    ));
    let plugin = drasi_host_sdk::plugins::load(&path)
        .with_context(|| format!("load trusted library {}", path.display()))?;
    println!("Loaded Stockroom's plugin from {}.", path.display());
    Ok(plugin)
}
```

The definition is unchanged: its kinds now come from the library. Build with
`--features dynamic-plugin,persistence` to include the tracked notifier of
Chapter 21.

Write diagnostics through the `log` facade, which the SDK re-exports as
`drasi_plugin_sdk::log`. A loaded library forwards its records to
the host's logger; a statically linked plugin shares the host's facade. A
component must not install its own logger, tracing subscriber or exporter.

The [plugin SDK guide](../../../components/plugin-sdk/README.md)
contains export and factory examples, and the
[plugin interface reference](../../../docs/reference/plugin-interface.md)
lists the exported symbols, payload limits and loading rules.

#### Build release artefacts

A release artefact is the library built in release mode for one target, with
a metadata file beside it. The repository's `xtask` builds and publishes every
plugin of the drasi-core workspace: a crate with the `dynamic-plugin` feature
and a `[package.metadata.drasi-plugin]` declaration is a plugin, whatever its
name. From your `drasi-core` checkout, list them:

```sh
cargo run --locked -p xtask -- list-plugins
```

```text
Dynamic plugins (35):
  SDK: 0.11.3, Core: 0.5.10, Lib: 0.9.3

  plugin/bootstrap-provider-http v0.11.3 (…/components/bootstrap-providers/http/Cargo.toml)
```

Each line is `plugin/<name>` and the package version; the count and versions
follow the checkout. `cargo run --locked -p xtask -- build-plugins --release`
builds them all into `target/release/plugins/`, add `--target <triple>` for
another target. For each library it writes `<library>.metadata.json`: the
Cargo `package` and published `name`, the version, the SDK, core and lib versions, the target triple and the
ABI version, which it reads from the marker the export macro embedded and
checks against the declared `abi-version`. A library whose marker disagrees
is refused before anything is published.

**Try it.** Build one plugin library in release mode from your `drasi-core`
checkout and read its ABI marker:

```sh
cargo build --locked --release --lib -p drasi-reaction-log --features dynamic-plugin
strings target/release/libdrasi_reaction_log.dylib | grep -o 'drasi-plugin-abi=[0-9.]*'
```

```text
drasi-plugin-abi=0.1.0
```

On Linux the library is `libdrasi_reaction_log.so`; if you set
`CARGO_TARGET_DIR`, it is under that directory's `release`. The marker names
the ABI the library was built for, the same value as `ABI_VERSION`.

#### Sign and publish to a registry

A published plugin is an OCI artefact. `cargo run --locked -p xtask -- publish-plugins`
pushes each built library with its metadata to
`<registry>/plugin/<name>:<tag>`, where the tag is the package version,
optionally followed by `-<pre-release>` and an architecture suffix:

| Option or variable | Meaning |
|---|---|
| `--registry` | The registry and namespace, `ghcr.io/drasi-project` by default |
| `--release`, `--target`, `--plugins-dir` | Which built libraries to publish |
| `--pre-release <label>`, `--tag <tag>`, `--arch-suffix <suffix>` | The tag |
| `--dry-run` | Show what would be published, without pushing |
| `--sign` | Sign each pushed artefact with cosign, then verify the signature |
| `OCI_REGISTRY_USERNAME`, `OCI_REGISTRY_PASSWORD` (or `GHCR_TOKEN`) | The registry login |

Each artefact carries annotations that a host reads before it downloads
anything, among them `io.drasi.plugin.name`, `io.drasi.plugin.abi-version` and the SDK, core and lib
versions. A host refuses an artefact whose ABI is missing or incompatible,
and after download it requires the annotation, the metadata and the
binary's own marker to agree.

With `--sign`, xtask runs `cosign sign --yes <reference>` on each pushed
artefact and then `cosign verify` against it, and fails the publication if
either fails:

- **Keyless signing**, the default, uses the ambient OIDC identity of the
  machine that runs it, such as a GitHub Actions workflow. The signing
  certificate records that identity, and the signature is logged in Sigstore's
  public transparency log.
- **Key-based signing** uses the key in `COSIGN_KEY`, a private key path or a
  KMS reference.
- Verification expects drasi-core's own publishing identity unless you set
  `COSIGN_VERIFY_KEY`, `COSIGN_VERIFY_CERTIFICATE_IDENTITY` or
  `COSIGN_VERIFY_CERTIFICATE_IDENTITY_REGEXP`, and
  `COSIGN_VERIFY_CERTIFICATE_OIDC_ISSUER`, to your own.

The repository's
[publish workflow](../../../.github/workflows/publish-plugins.yml) runs these
steps for each release target: it builds the release libraries for the
target, logs in to the registry, and publishes with `publish-plugins --sign`,
signing keylessly as the workflow itself. Pushing
needs registry credentials and signing needs cosign and an identity, so this
step runs in your release pipeline rather than on a reader's machine. If a
release's signing fails after its artefacts were pushed, the
[signature repair procedure](../../../docs/contributing/plugin-signature-repair.md)
signs the existing artefacts without publishing them again.

#### Verify a plugin before the host loads it

Loading a library runs its code with the application's privileges
([Load trusted code at the host](#load-trusted-code-at-the-host)), so a host
decides whether to trust a library before it loads it. The Host SDK's
registry client, behind its `registry` feature, does the checks a download
needs:

- `OciRegistryClient::with_verifier(config, CosignVerifier::new(verification))`
  creates a client that checks each downloaded artefact's cosign signature.
  The client uses the process's default rustls `CryptoProvider`, which the
  application installs first.
- `download_plugin` refuses an artefact whose ABI annotation, metadata and
  binary marker disagree or do not match the host, and returns the file's
  path with a `SignatureStatus`: `Verified` with the signer's issuer and
  subject, `Unsigned`, or `Tampered` when a signature exists but does not
  verify.
- The status only reports; the host decides. `matches_trusted_identity`
  compares a verified signer with a list of `TrustedIdentity` values, each an
  exact OIDC issuer and a subject pattern in which `*` matches anything.
  `VerificationConfig::effective_identities` gives drasi-project's GitHub
  Actions workflows when no identities are configured.

Drasi Server applies these checks to its own plugins: by default it loads
only plugins whose cosign signature verifies from a trusted identity, and
checks each file against its lockfile. Its
[configuration reference](https://github.com/drasi-project/drasi-server/blob/29ff787a28717bc760df9840d1f2264026a75263/README.md#configuration-reference) lists the settings.

An application that loads libraries from disk without a registry pins them
instead: the instance host's plugin allowlist names each library's absolute
path with an optional SHA-256 digest, which the host checks before it loads
the library
([instance-host configuration](../../../components/instance-host/README.md#configuration-and-persistent-identity)).

**Summary.** The conformance kit drives a source or reaction factory, linked
or loaded, through the lifecycle, retry, disposal, configuration and update
scenarios every production component passes, and a secret store or identity
provider through the provider scenarios. A plugin ships as its own crate with
both library types, a `dynamic-plugin` feature and a declaration of the ABI it
is built for, as Stockroom's `plugin/` crate does. xtask builds release artefacts, publishes them to an OCI
registry and signs them with cosign, and a host checks the ABI, the signature
and the signer's identity before it loads a library.

## Appendix A: Vocabulary

| Term | Meaning |
|---|---|
| Instance | One `DrasiLib` owner with its own application identity and runtime |
| Graph | The authoritative owner of components, connections, resources, and lifecycle |
| Component | A source, continuous model, query, reaction, service, or bootstrap provider in that graph |
| Reaction | A component that receives changes and acts on them outside the graph; it has no data outputs |
| Subscriber | A component that receives another component's output; see Subscriber / subscribe |
| Component ID / name | Immutable UUID / exact editable name unique within an instance |
| Predictable component ID | An ID derived from a component's instance, name, kind, state fingerprint, producers and stores, so it comes back on every start while those stay the same (`with_predictable_component_ids`) |
| Storage scope / partition | Where application state is stored / which component or named application store owns it |
| Output alias | A label for a selected output in a subscriber's configuration; not its producing component's identity |
| Generation | One constructed object for a component; replacement invalidates old handles |
| Incarnation | When one numbering of an output began, in microseconds since the Unix epoch; the graph assigns it, and a producer's changes are ordered by incarnation, then sequence; see [replay positions](#distinguish-input-output-and-replay-positions) |
| Element | A source-qualified graph node or relationship |
| Record | Immutable schema-defined identity and image bytes |
| Envelope | One identified change set with system metadata, context, and lineage |
| Stream | An ordered sequence emitted by one producer output |
| Port / edge / pipe | A data or bootstrap boundary of a component / a declared connection / its transport implementation |
| Component description | What a component guarantees: whether its progress survives a restart, the producer identity its outputs carry, and what its inputs require; the graph checks each edge against it |
| Producer identity | The identity of the stream an output publishes: durable (it and its positions survive a restart) or volatile (it changes with each construction); a component that attaches no producer progress claims no identity |
| Row signature | The evaluator's identity for a result row; it becomes the node's opaque identity within its output's dataset namespace, not its JSON value |
| Result node | The ordinary graph node a query publishes for one result row, with one property per `RETURN` alias |
| Dataset namespace | The data namespace stored in `ElementReference.namespace`: a dataset name the source chooses or receives, or a source plugin's component ID; never a component's editable name |
| Bootstrap | Coordinated initial loading and handover to live/replayed input |
| Bootstrap provider | A component with the `BootstrapProvider` role and no data ports; it serves snapshots on a bootstrap output |
| Bootstrap edge | A connection from a bootstrap output to a bootstrap input; it carries bootstrap sessions, never live data |
| Bootstrap session | One subscriber's snapshot request and the reply on that subscriber's edge: begin, records, then completion or failure |
| Handover boundary | The source positions a snapshot covers, reported as watermarks at completion; the subscriber skips live changes within it |
| Relay | A source that serves each downstream session from the provider on its `bootstrap` input and completes it with its own handover boundary |
| Snapshot output | A bootstrap output, conventionally `snapshot`, on which a provider or relaying source answers sessions and a query serves its committed results |
| Local provider | A provider connected directly to a query's `bootstrap` input; as the query's only bootstrap edge, the query's inputs are never asked |
| Subscriber / subscribe | A query, continuous model or reaction connected by an edge to a producer's output; it subscribes when the edge is added and unsubscribes when the edge is removed, without affecting the producer's other subscribers |
| Late subscriber | A subscriber added while its producer runs; it gets its own session and handover boundary |
| Catch-up | A returning persistent subscriber's request for the changes after its saved position, answered from the source's history or by a re-read |
| Port view | The graph's record of a producer's subscribers' saved positions; the producer resumes from it and confirms its upstream history only up to the oldest position a running subscriber saved |
| Composite bootstrap | Provider objects that `CompositeBootstrapProvider` combines for one query, with namespaced initialization state and one completion boundary |
| Checkpoint | A saved position proving only the owning processor's completion boundary |
| Outbox | Retained committed output that a query publishes again after a restart until its subscribers accept it |
| Journal | Retained transport entries and the progress of their subscribers |
| Admission | Acceptance of responsibility for input, possibly at a durable storage boundary |
| Handling | Completion of the work the reaction promises |
| Delivery failure | A reaction's classified `handle` error: a transient failure is retried in place with backoff; a permanent one follows the reaction's permanent-failure policy |
| Permanent-failure policy | Stall (stop at that input and fail the reaction) or Skip (acknowledge it without delivering, and count it) |
| Recovery domain | The owners whose state and progress must remain consistent with each other |
| Desired / observed | Accepted intent / the realized and running state |
| Health | `Healthy`, `Degraded` (running with a retryable failure, such as a reaction retrying a delivery), `Unavailable` or `Unknown` |
| Publication | One consistent `GraphInspection`: a sequence number, the desired graph, and every component's observed state |
| Tracing subscriber | The process's single global `tracing` collector, which filters log messages and spans and writes them out; see [Set up logging](#set-up-logging) |
| Component-log runtime | A `ComponentLogRuntime`: captures each component's recent log messages through its subscriber layer, for `subscribe_component_logs_by_name` |
| Telemetry profile | Which traces and metrics Drasi records: `Off` (default), `Basic`, `Debug`, or `Persistence`; logging is configured separately |
| Metric registration context | A `MetricRegistrationContext`: one host metrics recorder and the instruments registered with it, shared by every instance that uses the recorder |
| Factory / resource | Code that constructs a component from a specification / a shared service it uses |
| Graph definition | One YAML document that names each component, its kind, its settings and what it reads; DrasiLib compiles it into stored configuration and derives IDs, ports, streams and connections |
| Kind | The name of a registered factory, written `<publisher>.<role>/<name>`, such as `drasi.source/postgres-changes`; a definition names one for each component |
| Derived setting | A configuration field the graph fills in, such as a source's output `stream`; a definition never writes it |
| Seed / apply / merge | Create a new instance's configuration from a definition / move an existing instance to a definition / add and update from a definition without removing anything |
| Isolation group | The components a definition places in one child instance, run in its own supervised process |
| Lifecycle hooks | `initialize` prepares an object once; `start` and `stop` begin and end an activation; `pause` and `resume` hold processing temporarily; `dispose` retires the object |
| Quiesce / erase | Park processing with ownership retained / dispose with `StateIntent::Erase`, deleting everything a component holds when it is removed or an update resets its state |
| Assess / apply | Decide whether and at which boundary a configuration change can be made / make an accepted change at that boundary |
| Fingerprints | The state and runtime fingerprints a factory's `declare` returns for a configuration; a change of the state fingerprint rebuilds the component's state, a change of the runtime one rebuilds its object |
| Update plan | A `ComponentUpdatePlan`: whether a change is made in place, across a stop, or by replacing the object, and what happens to its state |
| Rebootstrap / reset | Rebuild a component's state from a consistent snapshot of its inputs / start it as a new component, erasing its own state and keeping what the graph holds for it |
| Configuration change | The journaled record of one accepted request: what it added, updated and removed, its update plans and its directives |
| Orphan | Stored data whose owner the configuration no longer has; pruned in the background at each start |
| Fence | Prevent further use of an owner whose state or operation outcome cannot yet be trusted |
| Frontier | An accepted progress boundary, such as an element's latest effective time or a merger's emitted time |
| Watermark | A source boundary known to be covered by a coordinated snapshot |
| Receipt | A record of a particular accepted or completed operation at a named boundary |
| Lease | A retained right or reservation with an explicit lifetime, such as a bounded output reader or a storage-operation reservation |
| QoS channel | One retained channel with named subscribers, independent cursors, and explicit delivery/retention policy |
| Plugin | A library of components built with `drasi-plugin-sdk` and loaded by a host from a dynamic library, or linked statically; trusted in-process code, not a sandbox |
| Host | The application that loads plugin libraries through `drasi-host-sdk` and runs their components in its graph |
| Host service | A graph-owned capability, such as committed progress or QoS admission, that a factory declares once in `Capabilities::services` and receives at construction in `ServiceBindings` |
| Quiescent / durable provider | A bootstrap provider that only streams records, consistent while writers are quiet / one whose completion hands over to a saved source position and state |
| Paired provider | A bootstrap provider opened by its source's coordinator from the source's own settings, so its snapshot hands over to that source's live changes |
| Conformance kit | The plugin SDK's `testing` module (feature `test-support`) that runs standard lifecycle, erase, configuration and update scenarios against a source or reaction factory, linked or loaded, and provider scenarios against a secret store or identity provider |
| Starting state | What a new subscriber's results are built from before it follows its producer's changes: a bootstrap session's records, or the producer's current contents |
| Served source | The source whose namespace and stream a bootstrap provider's records use; the graph supplies it from the edge, never from configuration |
| Service | A component with no data ports whose work is its `run` method; the graph drops `run` at a pause or stop and runs it again afterwards |
| Resource role | One of the three roles for resources a definition declares: state store, secret store or identity provider |
| Resource purpose | What a resource is to its user, described by `ResourcePurpose`: for example a store itself (`StateStore`), state kept in it (`State`) or a checkpoint |
| State store | A resource that supplies indexed and key-value state; a definition declares it under `stateStores` and selects it with `stateStore` |
| Release artefact | A plugin library built in release mode for one target, with its metadata, ready to publish to an OCI registry and sign with cosign |
| Delivery reaction | A reaction whose per-operation completion the host's `DeliveryRunner` records, so delivery resumes at the first unfinished operation; a transactional one commits each operation's effect in the host's transaction |
| Stateful continuous model | A continuous model built on the plugin SDK's `StatefulContinuousModel` runtime, which owns its storage, recovery, bootstrap and output readers; the plugin supplies only its `ContinuousModelLogic` |
| Indexed processing | The host-owned stores a continuous model receives as `HostProcessing` when its factory declares `Capabilities::indexed_processing` |
| Reconciliation | Work that brings the running components and resources toward an accepted desired definition |

## Appendix B: API and example navigation

Use the generated API reference for signatures and exhaustive options:

```sh
cargo doc --locked -p drasi-lib --no-deps --open
```

The book supplies the application path; the reference supplies the catalog.

| Task | Public interface or focused companion |
|---|---|
| Embed and own an application | `DrasiLib`, `DrasiLibBuilder`; [Stockroom starter](stockroom) and [source](stockroom/src/main.rs) |
| Compose components and connections | `drasi_lib::graph`; [schemas, ports, and pipes](../../../docs/reference/schemas-ports-pipes.md) |
| Create, find and rename components | `ComponentId`, `ComponentName`, `ComponentIds`, `component_by_name`, `component_by_id`, `rename_component_by_id`, `DrasiLibBuilder::with_predictable_component_ids`; [identity](#keep-identity-scopes-separate) and [assigned identities](#let-the-library-assign-component-identities) |
| Manage an object's lifetime | `Component`, `ComponentHandle`, `passive_component_lifecycle!`, `WorkerFailures`; [lifecycle hooks](#follow-an-object-from-creation-to-disposal) |
| Declare what a component guarantees | `InstanceDeclaration`, `Claim`, `Capability`, `ComponentDescription`; [component descriptions](#declare-what-a-component-guarantees) |
| Handle reaction delivery failures | `DeliveryFailure`, `PermanentFailurePolicy`, `ObservedComponent::skipped_inputs`; [delivery failures](#handle-delivery-failures) |
| Remove a component | `DrasiLib::remove_component`, `ComponentRemoval`; [removal and erase](#follow-an-object-from-creation-to-disposal) |
| Shut down and confirm cleanup | `DrasiLib::shutdown_with_outcome`, `ShutdownOutcome`; [cleanup errors](#preserve-errors-across-cleanup) |
| Change a running component's configuration | `ComponentFactory::declare` fingerprints, `ComponentManagement`, `apply_desired_state`; plugin `Field::change` marks, `PluginManagement`; [assess and apply](#change-a-components-configuration) |
| Configure a query and receive its results | The query plugin's query factory, `QueryExecutionSettings`, an application reaction with a snapshot input |
| Test time-dependent queries | `test-support`, `QueryTestControl`, `with_query_test_control_by_name`; [tests](../../tests/queries/query_test_control.rs) |
| Select inputs through the query API | `Query::with_input_by_name`, `with_input_port_by_name`; [chaining and initialization](#chain-maintained-outputs) |
| Normalize data | `MiddlewareModel`; [middleware guide](../../../docs/reference/middleware-model.md) |
| Reorder source time | `SourceTimeMergeModel`; [time-merge guide](../../../docs/reference/time-merge.md) |
| Retain transport and retry identity | `QosChannel`, `SourceAdmission`, `RetainedPipe`; [QoS guide](../../../docs/reference/pipe-qos.md) |
| Share source recovery | `InputPositionPolicy`; [Host bindings and recipes](../../../components/host-sdk/README.md#handled-input-progress-and-position-policy) |
| Load initial data over the graph | `BootstrapProviderComponent`, `BootstrapRelay`, `Query::with_bootstrap_provider`; [bootstrap providers](#connect-a-bootstrap-provider) and [graph bootstrap](../../src/graph/bootstrap.rs) |
| Bootstrap a query from another query | The upstream query's `snapshot` output; [initial data sources](#choose-where-a-querys-initial-data-comes-from) |
| Attach or combine provider objects | `QueryBootstrapResource`, `SubscriberBootstrapProvider`, `CompositeBootstrapProvider`; [query bootstrap contracts](../../src/graph/query/bootstrap.rs) |
| Pair source-owned initialization | Paired provider node on the source's `bootstrap` input; [Host coordination](../../../components/host-sdk/README.md#source-bootstrap-coordination) |
| Supply login credentials to a component | `IdentityProvider`, `IdentityResource`, `identity` recipe, `CredentialService`; [supply credentials](#supply-credentials-to-a-component) and [Host identity](../../../components/host-sdk/README.md#identity-and-credentials) |
| Track ordinary handled input | `ComponentRecovery::with_volatile_input_progress`; [input-progress cases](../../tests/recovery/input_progress.rs) |
| Recover a result view | `drasi_lib::application::snapshot_input`; [recover a keyed view](#recover-a-keyed-view-at-every-start) |
| Complete reaction work | `DeliveryRunner`; [persistent Stockroom](stockroom/src/persistence.rs) |
| Preserve transactions | `SourceTransactionBuilder`, `TransactionModel`, `SharedStorageGroup`; [transaction guide](../../../docs/reference/transaction-model.md) |
| Supply state and credentials | Secret store, identity provider and state store plugins; `HostManagementResources::with_provider_instance`, `DrasiLibBuilder::with_state_store`, `with_provider_registry`; [resource plugins](../../../components/host-sdk/README.md#resource-plugins-secret-stores-identity-providers-and-state-stores) |
| Describe and save an application | `GraphDefinition`, `DrasiLibBuilder::with_definition_yaml`, `with_parameters`, `seed_outcome`, `apply_definition`, `preview_definition`, `export_definition`, `management`; [graph definitions](#describe-the-application-as-a-graph-definition) and [managed configuration](../../../docs/reference/managed-configuration.md) |
| Follow configuration changes | `configuration_changes`, the `drasi.source/configuration-changes` source; [accept a revision](#accept-a-revision-then-reconcile-it) |
| Prune data no component owns | `DrasiLib::pruning_status`, `pruning_updates`; [orphan pruning](#prune-data-no-component-owns) |
| Inspect running state | `DrasiLib::inspect_graph`, `GraphInspector`, `graph_info`, `inspect_inventory`, `ComponentGraphView`, `list_continuous_models`, `list_reactions`; [health monitor](stockroom/src/cli.rs) |
| Discover source data | `DrasiLib::get_source_schema_by_name`, `graph_schema`; [metadata](#expose-metadata-without-exposing-secrets) |
| Configure logging and read component logs | `init_default_subscriber`, `ComponentLogRuntime`, `LogPolicy`, `DrasiLibBuilder::with_component_logging`, `DrasiLib::subscribe_component_logs_by_name`; [Set up logging](#set-up-logging) |
| Export traces and metrics | `TelemetryOptions`, `TelemetrySettings`, `TelemetryProfile`, `MetricRegistrationContext`, `otel-context` feature; [setup steps](#enable-observability-in-your-application), [observability example](../../../examples/lib/observability/README.md), [telemetry reference](../../../docs/reference/telemetry.md) |
| Observe committed query progress | `DrasiLib::continuous_model_progress_metrics`; [progress measurements](#follow-pressure-and-progress); [Drasi Server telemetry](https://github.com/drasi-project/drasi-server/blob/29ff787a28717bc760df9840d1f2264026a75263/docs/telemetry-configuration.md) |
| Understand internal data representation and flow | [Internal data design](../computation-graph-data-design.md): records, standard schemas, transport, query transformations, persistence and replay |
| Handle public failures | `DrasiError`, `error::OperationFailures`, `GraphError`, lifecycle reports |
| Author and export a plugin | `PluginComponent`, `PluginSource`, `PluginContinuousModel`, `PluginReaction`, `PluginService`, `Factory`, `PluginDefinition`, `export_plugin!`; [plugin authoring](#author-dynamic-plugin-components) and the [plugin SDK guide](../../../components/plugin-sdk/README.md) |
| Write a source, reaction or continuous model plugin | `config::Schema`, `config::Field`, `DerivedSetting`, `DeclareRequest`, `GraphChangeCodec`, `GraphChangeBatch`, `DeliveryFailure`, `DeliveryHandler`, `PluginTransactionalDeliveryReaction`, `GraphProducerIdentity`, `continuous_model::StatefulContinuousModel`; [source](#20-write-a-source-plugin), [reaction](#21-write-a-reaction-plugin) and [continuous model](#22-write-a-continuous-model-plugin) chapters, [tracked.rs](stockroom/src/extensions/tracked.rs), [reorder_list.rs](stockroom/src/extensions/reorder_list.rs) and [src/extensions](stockroom/src/extensions/mod.rs) |
| Declare host services | `Capabilities::services`, `HostServices`, `ServiceBindings`; [host services](#declare-host-services) |
| Write a bootstrap provider plugin | `BootstrapFactory`, `BootstrapOutputDescription`, `BootstrapSession`, `QuiescentBootstrapProvider`, `DurableBootstrapProvider`, `PairedBootstrapFactory`, `PluginSourceBootstrapCoordinator`; [bootstrap provider chapter](#23-write-a-bootstrap-provider-plugin) and [snapshot.rs](stockroom/src/extensions/snapshot.rs) |
| Write a service or resource plugin | `PluginService`, `SecretStoreFactory`, `SecretStore`, `IdentityProviderFactory`, `IdentityProvider`, `StateStoreFactory`, `ProviderFactoryMetadata`, `PluginDefinition::with_providers`, `drasi_core::graph::StateStore`; [services and resources chapter](#24-write-services-and-providers), [summary.rs](stockroom/src/extensions/summary.rs), [secrets.rs](stockroom/src/extensions/secrets.rs), [identity.rs](stockroom/src/extensions/identity.rs) and [ledger.rs](stockroom/src/ledger.rs) |
| Own plugin workers | `ActivationScope`, `PauseGate`, `passive_lifecycle!`, `drasi_contracts::runtime::workers`; [owned workers](#keep-background-work-owned) |
| Load plugin libraries | `drasi_host_sdk::plugins::load`, `PluginLibrary`, `PluginComponentFactory::specification`; [network.rs](stockroom/src/network.rs), [connect.rs](stockroom/src/connect.rs) and [Host SDK](../../../components/host-sdk/README.md#plugins) |
| Package a plugin as a library | `export_plugin!`, `[package.metadata.drasi-plugin]`; [the library crate](stockroom/plugin/src/lib.rs) and [export and version the library](#export-and-version-the-library) |
| Test a plugin | `drasi_plugin_sdk::testing` (`SourceConformance`, `ReactionConformance`, `secret_store_conformance`, `identity_conformance`), `drasi_host_sdk::plugins::conformance::LoadedTarget`; [conformance kit](#test-a-plugin-with-the-conformance-kit) and [conformance.rs](stockroom/src/extensions/conformance.rs) |
| Build, sign, publish and verify a plugin | `cargo run -p xtask -- build-plugins`, `publish-plugins --sign`; `drasi_host_sdk::registry` (`OciRegistryClient`, `CosignVerifier`, `TrustedIdentity`); [release artefacts](#build-release-artefacts), [signing](#sign-and-publish-to-a-registry) and [host verification](#verify-a-plugin-before-the-host-loads-it) |
| Choose an integration | [Plugin catalogue](../../../docs/reference/plugins.md); [component catalogue](../../../components/PLUGINS.md); [available integrations](#available-integrations) |
| Build a graph from a definition with linked plugins | `PluginLibrary::from_definition`, `PluginLibrary::register_factories`, `HostManagementResources`, `DrasiLibBuilder::with_definition`; [Connect external systems](#9-connect-external-systems) and [connect.rs](stockroom/src/connect.rs) |
| Run components in child processes | A definition's `isolation` groups; [process isolation](#run-components-in-a-separate-process), [instance host](../../../components/instance-host/README.md) and [bridges](../../../components/bridge-common/README.md) |
| Change the library implementation | [Maintainer's guide](../computation-graph-maintainers-guide.md) |

For book maintenance, `python3 lib/docs/developer-guide/check_book.py --test --network`
checks local links and source-linked excerpts, compiles every Rust fence with
explicit surrounding types, then runs the starter's default and extended
lesson tests in a fresh copy. The `--network` option builds the three
network libraries and Stockroom's `plugin/` library, and exercises HTTP/SSE
payloads, webhook delivery, retry, recovery and rejection, live destination
changes and the loaded plugin through the real application with logging
disabled.
These bounded smoke tests use local endpoints and temporary files, and run on
Linux/macOS; Windows remains unqualified. Omit `--network` to run only the
book and starter checks. The combined command is part of the repository test workflow.
JSON fences are syntax-checked, and the named Host resource recipes are also
deserialized into their public Rust configuration types.
The marked excerpts are compared with their compiled source; contextual
fragments receive the values named by their surrounding lesson. Compile-only
fragments are not executed as additional applications.

## Appendix C: Query-language essentials

Drasi's Cypher and GQL parsers target continuous graph calculations. Choose
the language with the query plugin's `language` setting (`cypher`, the default,
or `gql`), or with `Query::cypher` or `Query::gql` in the query builder. GQL means Graph Query Language, not GraphQL.
The language choice and supported functions are part of the query's
configuration identity.

### Clauses and patterns

| Construct | Use |
|---|---|
| `MATCH (p:Product)` | Select nodes by label and bind a variable |
| `MATCH (p)-[:STORED_IN]->(w)` | Follow a relationship, including a declared synthetic join |
| `OPTIONAL MATCH` | Preserve a row when the optional part is absent; missing values are null |
| `WHERE` | Filter input bindings or rows after a `WITH` |
| `WITH` | Project intermediate values and group aggregates for later clauses |
| `RETURN` | Define the maintained result fields and aliases |
| Aggregates such as `sum`, `count`, `min`, `max`, `avg`, `collect` | Maintain values over the implicit group formed by non-aggregate expressions |

A continuous result is a changing set of rows. Sort and page a local view;
`ORDER BY`, `LIMIT`, and `SKIP` are not supported by this query model.
Query clauses read and calculate; mutations enter through source changes rather
than query-language writes to an external database.

The parsers share an evaluator but are not promises of the entire Neo4j or
ISO GQL product surface. Validate the query at construction and keep
a regression test for expressions your application relies on.

Variable-length relationship patterns such as `[:DEPENDS_ON*1..3]` are not a
supported traversal feature. Query construction rejects quantified patterns,
including `*1`, even when the parser recognizes their syntax. Use unquantified
single-edge relationships or explicit fixed chains instead; bounds are never
silently treated as one edge.

### Values and comparisons

Graph properties include null, booleans, signed integers, floating-point numbers,
strings, lists, objects, and supported date/time/duration values. Query results
can also contain elements and element references. Core `VariableValue`
preserves these distinctions; JSON is a presentation boundary, not the full
type system.

Use explicit conversion when input is textual. `"3"` is a string, not an
integer quantity. Temporal strings likewise need parsing or typed construction.
Use `IS NULL` and deliberate fallback expressions such as `coalesce` for
optional data; missing related data is not an empty string or numeric zero.
The starter's `sum(p.quantity)` returns a floating-point total, so its JSON
result is `3.0` even when the input was integer `3`.

### Function families

| Need | Starting points |
|---|---|
| Numeric calculation | Arithmetic operators, `abs`, `ceil`, `floor`, `round` |
| Conversion and missing values | `toInteger`, `toFloat`, `toString`, `coalesce` in Cypher |
| Strings and collections | `size`, supported string functions, list expressions and aggregate `collect` |
| Time values | `date`, `datetime`, `duration` and the supported temporal constructors for the chosen language |
| Delayed/expiring conditions | `drasi.trueFor`, `drasi.trueLater`, `drasi.trueNowOrLater`, `drasi.trueUntil` |
| Previous/rolling values | `drasi.previousValue`, `drasi.previousDistinctValue`, `drasi.slidingWindow` |
| Historical element versions | `drasi.getVersionByTimestamp`, `drasi.getVersionsByTimeRange`, with an archive-enabled provider |

Function spellings and argument rules can differ between Cypher and GQL.
The [language function registrations](../../../functions-cypher/src/lib.rs)
and [GQL registrations](../../../functions-gql/src/lib.rs) are the exact
implementation inventory for this checkout. Use them with the
[executable language examples](../../../shared-tests/src) when choosing an
expression beyond the book's tested queries.

### More than one query

Fan one source output into several query components, each with a distinct
component ID and output stream. Each query owns its own indexes and result
identity. The application's slowest required downstream path can still apply
backpressure; independent queries are not a promise of isolated resources.

Chaining needs no conversion: a query's output is ordinary graph-change data,
so connect it to the second query's `in` port. Each result row is a node with the
`Result` label (or its configured `result.label`) whose properties are the first query's `RETURN` aliases. Result
nodes retract with ordinary deletions when the upstream row retracts, and the
second query evaluates them with the same evaluator as any source. Use a single
query with `WITH` when the calculation fits one query; chain when the maintained
intermediate state is itself a useful application boundary. Queries still have no
`ORDER BY`, `LIMIT` or `SKIP`.

For input selection, the query builder and the snapshot/live starting
boundary, use [Chain maintained outputs](#chain-maintained-outputs). Query syntax
alone does not decide how a new subscriber obtains existing producer state.


## Appendix D: Settings reference

The instance, query, configuration-store and Host SDK settings, with their
defaults, are in the [settings reference](../../../docs/reference/settings.md).
The chapters explain when to change them: queue and memory bounds in
[Chapter 6](#6-control-flow-ordering-and-memory), query storage in
[Chapter 10](#10-make-query-state-durable) and configuration in
[Chapter 17](#17-save-and-restore-an-application).
